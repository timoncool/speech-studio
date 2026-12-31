use super::{ffmpeg_command, FFMPEG};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub(crate) enum FlacError {
    System(String),
    Encode(String),
    Decode(String),
    Timeout,
    Cancelled(String),
}

impl From<std::io::Error> for FlacError {
    fn from(error: std::io::Error) -> Self {
        Self::System(error.to_string())
    }
}

impl std::fmt::Display for FlacError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::System(error) => write!(f, "FLAC I/O: {error}"),
            Self::Encode(error) => write!(f, "FLAC encode: {error}"),
            Self::Decode(error) => write!(f, "FLAC decode: {error}"),
            Self::Timeout => f.write_str("FLAC timeout"),
            Self::Cancelled(reason) => f.write_str(reason),
        }
    }
}

#[derive(Debug)]
pub(crate) struct TemporaryFlac {
    _work: Arc<tempfile::TempDir>,
    file: PathBuf,
    encoded: blake3::Hash,
    decoded_digest: blake3::Hash,
    pub(crate) decoded: PathBuf,
}

impl TemporaryFlac {
    pub(crate) fn path(&self) -> &Path {
        &self.file
    }

    pub(crate) fn verify_decoded(&self, check: impl Fn() -> Result<(), FlacError>) -> Result<(), FlacError> {
        if content_digest(&self.decoded, check)? != self.decoded_digest {
            return Err(FlacError::Decode("candidate decoded WAV changed during verification".into()));
        }
        Ok(())
    }

    pub(crate) fn vad_samples(
        &self, retained: &Path, expected: std::ops::RangeInclusive<u64>, guard: &dyn Fn() -> Result<(), String>,
        cut: Option<Arc<tempfile::TempDir>>,
    ) -> Result<Vec<f32>, FlacError> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let wav = self._work.path().join("vad.wav");
        let mut command = ffmpeg_command(Path::new(FFMPEG), &[]);
        let format = if cut.is_some() { "wav" } else { "flac" };
        command.args(["-nostdin", "-v", "error", "-xerror", "-f", format])
            .args(super::to_16k_mono_args(retained, &wav));
        run(&mut command, deadline, guard, Stage::Decode, (self._work.clone(), cut))?;
        let mut samples = Vec::new();
        scan_pcm::<2>(&wav, 16_000, expected, deadline, guard, |_, frame| {
            samples.push(frame as f32 / 32768.0);
            Ok(())
        })?;
        Ok(samples)
    }

    pub(crate) fn verify_encoded(&self, check: impl Fn() -> Result<(), FlacError>) -> Result<(), FlacError> {
        if content_digest(self.path(), check)? != self.encoded {
            return Err(FlacError::Encode("candidate FLAC changed during verification".into()));
        }
        Ok(())
    }
}

pub(crate) fn content_digest(path: &Path, check: impl Fn() -> Result<(), FlacError>) -> Result<blake3::Hash, FlacError> {
    let mut file = std::fs::File::open(path)?;
    let mut digest = blake3::Hasher::new();
    let mut buffer = [0u8; 16384];
    loop {
        check()?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(digest.finalize());
        }
        digest.update(&buffer[..count]);
    }
}

enum Stage {
    Encode,
    Decode,
}

fn check_deadline(deadline: Instant, guard: &dyn Fn() -> Result<(), String>) -> Result<(), FlacError> {
    guard().map_err(FlacError::Cancelled)?;
    if Instant::now() >= deadline {
        return Err(FlacError::Timeout);
    }
    Ok(())
}

struct Codec<T> {
    tracked: dub_core::proc::ChildGuard,
    child: std::process::Child,
    _files: T,
}

// Only loss of the child relationship/handle permits abandoning cleanup.
fn lost_child(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    let lost = windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE as i32;
    #[cfg(not(windows))]
    let lost = libc::ECHILD;
    error.raw_os_error() == Some(lost)
}

fn poll_codec(
    result: std::io::Result<Option<std::process::ExitStatus>>,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    match result {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock) => Ok(None),
        other => other,
    }
}

impl<T: Send + 'static> Codec<T> {
    // Reserve a cleanup thread before spawning: a resource-starved server may not
    // be able to create one after a failed kill. The PID hook is job-thread local.
    fn reaper() -> std::io::Result<std::sync::mpsc::Sender<Self>> {
        Self::reaper_with_poll(std::process::Child::try_wait)
    }

    fn reaper_with_poll(
        poll: fn(&mut std::process::Child) -> std::io::Result<Option<std::process::ExitStatus>>,
    ) -> std::io::Result<std::sync::mpsc::Sender<Self>> {
        let (send, receive) = std::sync::mpsc::channel::<Self>();
        let owner = crate::jobs::current();
        std::thread::Builder::new().name("codec-reaper".into()).spawn(move || {
            // ChildGuard removes the PID via the current thread's job hook.
            // Bind the codec last so every exit drops it before restoring the job.
            let _entered = owner.map(crate::jobs::enter);
            let Ok(mut codec) = receive.recv() else { return };
            let mut reported = false;
            loop {
                match poll(&mut codec.child) {
                    Ok(Some(_)) => return,
                    Err(error) if lost_child(&error) => return,
                    _ => {}
                }
                // A failed nonblocking poll is not evidence of exit. After
                // termination succeeds the background owner can wait directly.
                match codec.child.kill().and_then(|_| codec.child.wait()) {
                    Ok(_) => {
                        drop(codec.tracked);
                        return;
                    }
                    Err(error) if lost_child(&error) => {
                        drop(codec.tracked);
                        eprintln!("ffmpeg cleanup wait failed: {error}");
                        return;
                    }
                    Err(error) => {
                        if !reported {
                            eprintln!("ffmpeg cleanup failed: {error}");
                            reported = true;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })?;
        Ok(send)
    }

    fn terminate(mut self, reaper: std::sync::mpsc::Sender<Self>, reap_by: Instant) -> Result<(), FlacError> {
        let mut failure = None;
        let mut kill_sent = false;
        while Instant::now() < reap_by {
            match poll_codec(self.child.try_wait()) {
                Ok(Some(_)) => {
                    drop(self.tracked);
                    return Ok(());
                }
                Ok(None) if !kill_sent => {
                    failure = self.child.kill().err();
                    kill_sent = failure.is_none();
                }
                Ok(None) => {}
                Err(error) if lost_child(&error) => {
                    drop(self.tracked);
                    return Err(error.into());
                }
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let reason = failure.map_or_else(|| "termination delayed".to_string(), |error| error.to_string());
        reaper.send(self).expect("codec reaper waits for ownership");
        Err(FlacError::System(format!("ffmpeg cleanup pending: {reason}")))
    }

    fn wait(
        mut self, reaper: std::sync::mpsc::Sender<Self>, check: impl Fn() -> Result<(), FlacError>,
        mut poll: impl FnMut(&mut std::process::Child) -> std::io::Result<Option<std::process::ExitStatus>>,
    ) -> Result<std::process::ExitStatus, FlacError> {
        let failure = loop {
            // Keep ownership outside the unwind boundary. The job queue handles
            // panics, so unwinding the worker does not stop its child.
            let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check().map(|()| poll_codec(poll(&mut self.child)))
            }));
            let result = match attempt {
                Ok(Ok(result)) => result,
                Ok(Err(error)) => break error,
                Err(payload) => {
                    if let Err(error) = self.terminate(reaper, Instant::now() + Duration::from_secs(1)) {
                        eprintln!("ffmpeg cleanup after panic: {error}");
                    }
                    std::panic::resume_unwind(payload);
                }
            };
            match result {
                Ok(Some(status)) => return Ok(status),
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(error) if lost_child(&error) => return Err(error.into()),
                Err(error) => break error.into(),
            }
        };
        Err(self.interrupted(reaper, Instant::now() + Duration::from_secs(1), failure))
    }

    fn interrupted(self, reaper: std::sync::mpsc::Sender<Self>, reap_by: Instant, cause: FlacError) -> FlacError {
        if let Err(cleanup) = self.terminate(reaper, reap_by) {
            eprintln!("ffmpeg cleanup after {cause}: {cleanup}");
        }
        cause
    }
}

fn abnormal_exit(status: std::process::ExitStatus) -> bool {
    let Some(code) = status.code() else { return true };
    // NT exceptions, not the negative AVERROR codes returned by FFmpeg.
    cfg!(windows) && matches!(code as u32, 0xC000_0000..=0xCFFF_FFFF | 0x8000_0003 | 0x8000_0004)
}

fn run(
    command: &mut Command, deadline: Instant, guard: &dyn Fn() -> Result<(), String>,
    stage: Stage, files: impl Send + 'static,
) -> Result<(), FlacError> {
    let check = || check_deadline(deadline, guard);
    // File-backed diagnostics cannot fill a pipe while the parent polls for cancellation.
    let mut log = tempfile::tempfile()?;
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(log.try_clone()?);
    check()?;
    let reaper = Codec::reaper()?;
    let child = dub_core::proc::dies_with_parent(command).spawn()?;
    let tracked = dub_core::proc::track(child.id());
    let codec = Codec { child, tracked, _files: files };
    let status = codec.wait(reaper, &check, std::process::Child::try_wait)?;
    // JobCtl can kill the tracked process without the supplied guard noticing.
    crate::jobs::check_cancelled().map_err(FlacError::Cancelled)?;
    check()?;
    if abnormal_exit(status) {
        return Err(FlacError::System(format!("ffmpeg terminated abnormally: {status}")));
    }
    if !status.success() || log.metadata()?.len() != 0 {
        const TAIL: usize = 2048;
        let mut buffer = [0u8; TAIL + 8192];
        let mut kept = 0;
        let mut corruption = None;
        let mut system = None;
        log.rewind()?;
        loop {
            check()?;
            let read = log.read(&mut buffer[kept..])?;
            if read == 0 {
                break;
            }
            let end = kept + read;
            if system.is_none() {
                // A generic decode prefix can precede the actual cause by a log chunk.
                let detail = String::from_utf8_lossy(&buffer[..end]).to_ascii_lowercase();
                system = system_marker(&detail);
                corruption = corruption.or_else(|| corruption_marker(&detail));
            }
            // Keep the display tail across reads so a diagnostic split across chunks still matches.
            kept = end.min(TAIL);
            buffer.copy_within(end - kept..end, 0);
        }
        // With -v error even an unfamiliar diagnostic invalidates a successful exit.
        if status.success() && kept == 0 {
            return Ok(());
        }
        let message = format!("ffmpeg {status}: {}", String::from_utf8_lossy(&buffer[..kept]));
        return Err(match (system, stage, corruption) {
            (Some(cause), _, _) => FlacError::System(format!("{cause}: {message}")),
            (None, Stage::Encode, Some(marker)) => FlacError::Encode(format!("{marker}: {message}")),
            (None, Stage::Decode, Some(marker)) => FlacError::Decode(format!("{marker}: {message}")),
            // A failed diagnostic write (e.g. a full volume) is not evidence against the audio.
            (None, _, None) => FlacError::System(message),
        });
    }
    Ok(())
}

fn flac_encoder(source: &Path, file: &Path) -> Command {
    let mut encode = ffmpeg_command(Path::new(FFMPEG), &[]);
    // Autodetection reports invalid data if the installed build lacks the WAV demuxer.
    encode.args(["-nostdin", "-v", "error", "-xerror", "-n", "-f", "wav", "-i"]).arg(source)
        .args(["-map", "0:a:0", "-c:a", "flac", "-sample_fmt", "s32", "-bits_per_raw_sample", "24",
            "-f", "flac"]).arg(file);
    encode
}

pub(crate) fn temporary_flac(
    samples: &[f32], rate: u32, guard: &dyn Fn() -> Result<(), String>,
) -> Result<TemporaryFlac, FlacError> {
    let deadline = Instant::now() + Duration::from_secs(60);
    check_deadline(deadline, guard)?;
    if rate == 0 || samples.is_empty() {
        return Err(FlacError::Encode("invalid PCM".into()));
    }
    let work = Arc::new(tempfile::Builder::new().prefix("candidate-").tempdir()?);
    let source = work.path().join("source.wav");
    let file = work.path().join("candidate.flac");
    let native = work.path().join("native.wav");
    let decoded = work.path().join("decoded.wav");
    stage_pcm(&source, samples, rate, deadline, guard)?;
    let mut encode = flac_encoder(&source, &file);
    run(&mut encode, deadline, guard, Stage::Encode, work.clone())?;
    let encoded = content_digest(&file, || check_deadline(deadline, guard))?;
    verify_streaminfo(&file, rate, samples.len())?;
    decode_flac(&file, &native, deadline, guard, work.clone())?;
    let native_digest = content_digest(&native, || check_deadline(deadline, guard))?;
    verify_pcm(&native, rate, samples, deadline, guard)?;
    if content_digest(&native, || check_deadline(deadline, guard))? != native_digest {
        return Err(FlacError::Decode("native WAV changed during verification".into()));
    }
    // Sound measurements must use the same conversion and rounding as decode_for_check.
    let mut extract = ffmpeg_command(Path::new(FFMPEG), &[]);
    extract.args(["-nostdin", "-v", "error", "-xerror", "-f", "flac"])
        .args(super::extract_audio_args(&file, &decoded, rate, 1));
    run(&mut extract, deadline, guard, Stage::Decode, work.clone())?;
    let decoded_digest = content_digest(&decoded, || check_deadline(deadline, guard))?;
    let count = samples.len() as u64;
    scan_pcm::<2>(&decoded, rate, count..=count, deadline, guard, |index, frame| {
        // This check only binds the reduced view to the source; the native
        // comparison above is exact even for differences below a PCM16 step.
        let native = pcm24(samples[index]);
        if frame != native >> 8 && frame != (native + 255) >> 8 {
            return Err(FlacError::Decode("QC PCM mismatch".into()));
        }
        Ok(())
    })?;
    let audio = TemporaryFlac { _work: work, file, decoded, encoded, decoded_digest };
    audio.verify_decoded(|| check_deadline(deadline, guard))?;
    audio.verify_encoded(|| check_deadline(deadline, guard))?;
    check_deadline(deadline, guard)?;
    Ok(audio)
}

fn pcm24(sample: f32) -> i32 {
    (sample * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32
}

fn stage_pcm(
    path: &Path, samples: &[f32], rate: u32, deadline: Instant, guard: &dyn Fn() -> Result<(), String>,
) -> Result<(), FlacError> {
    check_deadline(deadline, guard)?;
    let spec = hound::WavSpec {
        channels: 1, sample_rate: rate, bits_per_sample: 24, sample_format: hound::SampleFormat::Int,
    };
    let failure = |error: hound::Error| FlacError::System(format!("{}: {error}", path.display()));
    let mut writer = hound::WavWriter::create(path, spec).map_err(failure)?;
    for chunk in samples.chunks(4096) {
        check_deadline(deadline, guard)?;
        for &sample in chunk {
            if !sample.is_finite() {
                return Err(FlacError::Encode("invalid PCM".into()));
            }
            writer.write_sample(pcm24(sample)).map_err(failure)?;
        }
    }
    check_deadline(deadline, guard)?;
    writer.finalize().map_err(failure)?;
    check_deadline(deadline, guard)
}

fn verify_streaminfo(path: &Path, rate: u32, frames: usize) -> Result<(), FlacError> {
    let (native_rate, channels, bits, total) = streaminfo(path)?;
    if rate == 0 || native_rate != rate || channels != 1 || bits != 24 || total == 0 || total != frames as u64 {
        return Err(FlacError::Encode(format!(
            "invalid FLAC STREAMINFO: {native_rate} Hz, {channels} channels, {bits} bits, {total} frames"
        )));
    }
    Ok(())
}

pub(crate) fn streaminfo(path: &Path) -> Result<(u32, u64, u64, u64), FlacError> {
    let mut file = std::fs::File::open(path)?;
    let mut header = [0u8; 42];
    if let Err(error) = file.read_exact(&mut header) {
        return Err(if error.kind() == std::io::ErrorKind::UnexpectedEof {
            FlacError::Encode("truncated FLAC STREAMINFO".into())
        } else {
            error.into()
        });
    }
    // Apply the take reader's bounds to this same read, without reopening the path.
    let min_block = u16::from_be_bytes([header[8], header[9]]);
    let max_block = u16::from_be_bytes([header[10], header[11]]);
    let bad_frames = header[15..18] != [0; 3] && header[12..15] > header[15..18];
    if &header[..4] != b"fLaC" || header[4] & 0x7f != 0 || header[5..8] != [0, 0, 34]
        || min_block < 16 || max_block < min_block || bad_frames {
        return Err(FlacError::Encode("invalid FLAC STREAMINFO header".into()));
    }
    // STREAMINFO packs sample rate, channels minus one, depth minus one and total samples into 64 bits.
    let format = u64::from_be_bytes(header[18..26].try_into().unwrap());
    let native_rate = (format >> 44) as u32;
    let channels = ((format >> 41) & 7) + 1;
    let bits = ((format >> 36) & 31) + 1;
    let total = format & ((1 << 36) - 1);
    Ok((native_rate, channels, bits, total))
}

pub(crate) fn decode_flac(
    file: &Path, decoded: &Path, deadline: Instant, guard: &dyn Fn() -> Result<(), String>,
    work: Arc<tempfile::TempDir>,
) -> Result<(), FlacError> {
    let mut decode = ffmpeg_command(Path::new(FFMPEG), &[]);
    // Frame threading can report ENOSYS for a truncated last packet. Decode sequentially
    // here so that the exact PCM length and sample checks can identify partial audio.
    decode.args(["-nostdin", "-v", "error", "-xerror", "-threads", "1", "-err_detect", "crccheck+explode",
        "-n", "-f", "flac", "-i"]).arg(file)
        .args(["-map", "0:a:0", "-c:a", "pcm_s32le", "-bits_per_raw_sample", "32"]).arg(decoded);
    run(&mut decode, deadline, guard, Stage::Decode, work)
}

fn system_marker(detail: &str) -> Option<&'static str> {
    ["cannot allocate memory", "out of memory", "not enough memory", "failed to allocate",
        "memory allocation failed", "no space left on device", "disk quota exceeded",
        "input/output error", "i/o error", "permission denied", "access is denied",
        "read-only file system", "no such file or directory", "too many open files",
        "resource temporarily unavailable", "decoder not found", "unknown decoder",
        "no decoder found", "decoder unavailable", "encoder not found", "unknown encoder",
        "no encoder found", "encoder unavailable", "function not implemented",
        "unable to choose an output format", "unable to find a suitable output format",
        "unknown output format", "is not a suitable output format", "muxer not found",
        "unknown muxer", "no muxer found", "muxer unavailable", "unknown input format",
        "demuxer not found", "unknown demuxer"]
        .into_iter().find(|marker| detail.contains(*marker))
}

fn corruption_marker(detail: &str) -> Option<&'static str> {
    ["invalid data found when processing input", "error while decoding stream", "does not contain any stream",
        "invalid residual", "decode_frame() failed",
        "crc mismatch", "crc error", "invalid frame header", "invalid sync code", "corrupt input packet",
        "corrupt packet", "packet corrupt", "invalid subframe padding"]
        .into_iter().find(|marker| detail.contains(*marker))
}

// Hound turns a zero-length read inside a header or chunk into ErrorKind::Other.
struct HeaderReader(std::io::BufReader<std::fs::File>);

impl Read for HeaderReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.0.read(buffer)?;
        if count == 0 && !buffer.is_empty() {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        Ok(count)
    }
}

fn verify_pcm(
    path: &Path, rate: u32, samples: &[f32], deadline: Instant, guard: &dyn Fn() -> Result<(), String>,
) -> Result<(), FlacError> {
    let count = samples.len() as u64;
    scan_pcm::<4>(path, rate, count..=count, deadline, guard, |index, frame| {
        // FFmpeg left-aligns PCM24 in s32. Only the ordinary QC view drops the low bits.
        if frame != pcm24(samples[index]) << 8 {
            return Err(FlacError::Decode("FLAC round-trip mismatch".into()));
        }
        Ok(())
    })
}

fn scan_pcm<const WIDTH: usize>(
    path: &Path, rate: u32, expected: std::ops::RangeInclusive<u64>, deadline: Instant,
    guard: &dyn Fn() -> Result<(), String>, mut consume: impl FnMut(usize, i32) -> Result<(), FlacError>,
) -> Result<(), FlacError> {
    check_deadline(deadline, guard)?;
    let invalid = |error: hound::Error| match error {
        hound::Error::IoError(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => FlacError::from(e),
        _ => FlacError::Decode(error.to_string()),
    };
    let file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let reader = hound::WavReader::new(HeaderReader(std::io::BufReader::new(file))).map_err(invalid)?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_rate != rate || usize::from(spec.bits_per_sample) != WIDTH * 8
        || spec.sample_format != hound::SampleFormat::Int || reader.duration() == 0
        || !expected.contains(&u64::from(reader.duration())) {
        return Err(FlacError::Decode(format!("invalid decoded stream: {spec:?}, {} frames", reader.duration())));
    }
    let frames = reader.duration() as usize;
    let mut buffered = reader.into_inner().0;
    // Hound derives duration from block alignment, not valid bits. The data chunk
    // must declare the packed width per mono frame, and those bytes must exist.
    buffered.seek_relative(-4)?;
    let mut length = [0; 4];
    buffered.read_exact(&mut length).map_err(|error| invalid(hound::Error::IoError(error)))?;
    let declared = u64::from(u32::from_le_bytes(length));
    if declared != WIDTH as u64 * frames as u64 || buffered.stream_position()? + declared != size {
        return Err(FlacError::Decode("incomplete or excess PCM data".into()));
    }
    for index in 0..frames {
        if index % 4096 == 0 {
            check_deadline(deadline, guard)?;
        }
        let mut bytes = [0; 4];
        buffered.read_exact(&mut bytes[4 - WIDTH..]).map_err(|error| invalid(hound::Error::IoError(error)))?;
        consume(index, i32::from_le_bytes(bytes) >> ((4 - WIDTH) * 8))?;
    }
    check_deadline(deadline, guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_codec() {
        match std::env::var("SPEECH_TEST_CODEC").as_deref() {
            Ok("hang") => std::thread::sleep(Duration::from_secs(30)),
            Ok("corrupt-success") => eprintln!("CRC error"),
            Ok("padding-success") => eprintln!("invalid subframe padding"),
            Ok("unknown-success") => eprintln!("unexpected decoder failure"),
            Ok("memory") => {
                eprintln!("Error while decoding stream #0:0: Cannot allocate memory");
                std::process::exit(7);
            }
            Ok("io-success") => eprintln!("Error while decoding stream #0:0: Input/output error"),
            Ok("split-system") => {
                eprintln!("Error while decoding stream #0:0: {}No space left on device{}",
                    "x".repeat(10200), "y".repeat(12000));
                std::process::exit(7);
            }
            Ok("reject") => {
                eprintln!("Invalid data found when processing input");
                std::process::exit(7);
            }
            Ok("long-reject") => {
                eprintln!("{}Invalid data found when processing input{}", "x".repeat(10232), "y".repeat(12000));
                std::process::exit(7);
            }
            Ok(marker @ ("Error while decoding stream" | "does not contain any stream")) => {
                eprintln!("{}{marker}{}", "x".repeat(10232), "y".repeat(12000));
                std::process::exit(7);
            }
            Ok("silent-failure") => std::process::exit(7),
            Ok("unexplained") => {
                eprintln!("Failed to finish processing");
                std::process::exit(7);
            }
            Ok("missing-wav") => {
                eprintln!("Unknown input format: 'wav'");
                std::process::exit(7);
            }
            Ok("missing-muxer") => {
                eprintln!("Unable to choose an output format for 'candidate.flac'");
                std::process::exit(7);
            }
            Ok("missing-encoder") => {
                eprintln!("Unknown encoder 'flac'");
                std::process::exit(7);
            }
            Ok("missing") => {
                eprintln!("Decoder not found");
                std::process::exit(7);
            }
            Ok("disk") => {
                eprintln!("No space left on device");
                std::process::exit(7);
            }
            _ => {}
        }
    }

    fn fake(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--nocapture", "--exact", "audio::media::acting_process::tests::fake_codec"])
            .env("SPEECH_TEST_CODEC", mode);
        command
    }

    #[tokio::test]
    async fn job_cancellation_kills_the_tracked_codec_without_cooperative_polling() {
        use crate::jobs::{JobKind, JobMeta, JobQueue};
        let queue = JobQueue::new();
        let (started, ready) = tokio::sync::oneshot::channel();
        let (finished, result) = tokio::sync::oneshot::channel();
        let job = queue.enqueue(JobMeta::new(JobKind::Render, None), Box::new(move |_| {
            let started = std::cell::Cell::new(Some(started));
            let before_spawn = std::cell::Cell::new(true);
            let observe = || {
                if !before_spawn.replace(false) {
                    if let Some(sender) = started.take() {
                        sender.send(()).unwrap();
                    }
                }
                Ok(())
            };
            let outcome = run(&mut fake("hang"), Instant::now() + Duration::from_secs(10), &observe, Stage::Encode, ());
            finished.send(outcome).unwrap();
            crate::jobs::check_cancelled()?;
            Ok(serde_json::Value::Null)
        })).await.unwrap();
        ready.await.unwrap();
        queue.cancel(&job).await.unwrap();
        assert!(matches!(result.await.unwrap(), Err(FlacError::Cancelled(reason)) if reason == crate::jobs::CANCELLED));
    }

    #[test]
    fn silent_abnormal_exit_is_not_a_codec_rejection() {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert!(abnormal_exit(std::process::ExitStatus::from_raw(libc::SIGKILL)));
            assert!(!abnormal_exit(std::process::ExitStatus::from_raw(7 << 8)));
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            assert!(abnormal_exit(std::process::ExitStatus::from_raw(0xC000_0005)));
            assert!(!abnormal_exit(std::process::ExitStatus::from_raw(7)));
        }
    }

    #[test]
    fn encoder_declares_the_staged_wav_before_the_input_path() {
        let source = Path::new("source.wav");
        let command = flac_encoder(source, Path::new("candidate.flac"));
        let args = command.get_args().collect::<Vec<_>>();
        let input = args.iter().position(|arg| *arg == source.as_os_str()).unwrap();
        assert_eq!(&args[input - 3..input], &["-f", "wav", "-i"].map(std::ffi::OsStr::new));
    }

    #[test]
    fn encoder_system_failures_are_not_audio_rejections() {
        for mode in ["silent-failure", "unexplained", "unknown-success"] {
            let deadline = Instant::now() + Duration::from_secs(5);
            let result = run(&mut fake(mode), deadline, &|| Ok(()), Stage::Encode, ());
            assert!(matches!(result, Err(FlacError::System(_))), "{mode}: {result:?}");
        }
        for (mode, cause) in [
            ("missing-wav", "unknown input format"),
            ("io-success", "input/output error"),
            ("disk", "no space left on device"), ("memory", "cannot allocate memory"),
            ("split-system", "no space left on device"), ("missing-encoder", "unknown encoder"),
            ("missing-muxer", "unable to choose an output format"),
        ] {
            let deadline = Instant::now() + Duration::from_secs(5);
            let result = run(&mut fake(mode), deadline, &|| Ok(()), Stage::Encode, ());
            assert!(matches!(result, Err(FlacError::System(ref message))
                if message.starts_with(cause) && message.len() < 2300), "{result:?}");
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(matches!(run(&mut fake("reject"), deadline, &|| Ok(()), Stage::Encode, ()),
            Err(FlacError::Encode(_))));
    }

    #[test]
    fn unavailable_rejected_stalled_and_cancelled_are_not_success() {
        let deadline = || Instant::now() + Duration::from_secs(5);
        let dir = tempfile::tempdir().unwrap();
        let mut missing = Command::new(dir.path().join("missing.exe"));
        assert!(matches!(run(&mut missing, deadline(), &|| Ok(()), Stage::Decode, ()), Err(FlacError::System(_))));
        assert!(matches!(run(&mut fake("reject"), deadline(), &|| Ok(()), Stage::Decode, ()), Err(FlacError::Decode(_))));
        for refusal in ["Error while decoding stream", "does not contain any stream"] {
            let result = run(&mut fake(refusal), deadline(), &|| Ok(()), Stage::Decode, ());
            assert!(matches!(result, Err(FlacError::Decode(ref message))
                if message.starts_with(&refusal.to_ascii_lowercase()) && message.len() < 2300), "{result:?}");
        }
        for (mode, cause) in [
            ("memory", "cannot allocate memory"), ("io-success", "input/output error"),
            ("split-system", "no space left on device"),
        ] {
            let result = run(&mut fake(mode), deadline(), &|| Ok(()), Stage::Decode, ());
            assert!(matches!(result, Err(FlacError::System(ref message))
                if message.starts_with(cause) && message.len() < 2300), "{result:?}");
        }
        assert!(matches!(run(&mut fake("corrupt-success"), deadline(), &|| Ok(()), Stage::Decode, ()),
            Err(FlacError::Decode(message)) if message.contains("crc error")));
        assert!(matches!(run(&mut fake("padding-success"), deadline(), &|| Ok(()), Stage::Decode, ()),
            Err(FlacError::Decode(message)) if message.contains("invalid subframe padding")));
        assert!(matches!(run(&mut fake("unknown-success"), deadline(), &|| Ok(()), Stage::Decode, ()),
            Err(FlacError::System(message)) if message.contains("unexpected decoder failure")));
        assert!(matches!(run(&mut fake("long-reject"), deadline(), &|| Ok(()), Stage::Decode, ()),
            Err(FlacError::Decode(message)) if message.contains("invalid data found") && message.len() < 2300));
        assert!(matches!(run(&mut fake("missing"), deadline(), &|| Ok(()), Stage::Decode, ()), Err(FlacError::System(_))));
        assert!(matches!(run(&mut fake("disk"), deadline(), &|| Ok(()), Stage::Decode, ()), Err(FlacError::System(_))));
        let short = Instant::now() + Duration::from_millis(150);
        assert!(matches!(run(&mut fake("hang"), short, &|| Ok(()), Stage::Encode, ()), Err(FlacError::Timeout)));
        let started = std::cell::Cell::new(false);
        let cancel = || if started.replace(true) { Err("stop".into()) } else { Ok(()) };
        assert!(matches!(run(&mut fake("hang"), deadline(), &cancel, Stage::Encode, ()), Err(FlacError::Cancelled(_))));
        assert!(matches!(temporary_flac(&[0.1], 24000, &cancel), Err(FlacError::Cancelled(_))));
    }

    #[test]
    fn terminal_wait_errors_are_not_pending_children() {
        use std::io::{Error, ErrorKind};
        for kind in [ErrorKind::Interrupted, ErrorKind::WouldBlock] {
            assert!(poll_codec(Err(kind.into())).unwrap().is_none());
        }
        for kind in [ErrorKind::Other, ErrorKind::InvalidInput, ErrorKind::PermissionDenied] {
            assert!(!lost_child(&Error::from(kind)));
            assert_eq!(poll_codec(Err(Error::from(kind))).unwrap_err().kind(), kind);
        }
        #[cfg(windows)]
        assert!(lost_child(&Error::from_raw_os_error(windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE as i32)));
        #[cfg(not(windows))]
        assert!(lost_child(&Error::from_raw_os_error(libc::ECHILD)));
    }

    fn assert_codec_stops(
        wait: impl FnOnce(Codec<tempfile::TempDir>, std::sync::mpsc::Sender<Codec<tempfile::TempDir>>),
    ) {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().to_owned();
        let reaper = Codec::reaper().unwrap();
        let mut command = fake("hang");
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = dub_core::proc::dies_with_parent(&mut command).spawn().unwrap();
        let tracked = dub_core::proc::track(child.id());
        let mut pipe = child.stdout.take().unwrap();
        wait(Codec { child, tracked, _files: work }, reaper);
        // Dropping Child alone leaves the write end open for the full fake hang.
        let (done, closed) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            std::io::copy(&mut pipe, &mut std::io::sink()).unwrap();
            done.send(()).unwrap();
        });
        closed.recv_timeout(Duration::from_secs(5)).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while path.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!path.exists());
    }

    #[test]
    fn reaper_handoff_preserves_the_interruption_cause() {
        assert_codec_stops(|codec, reaper| {
            let cause = codec.interrupted(reaper, Instant::now(), FlacError::Timeout);
            assert!(matches!(cause, FlacError::Timeout));
        });
        assert_codec_stops(|codec, reaper| {
            let cause = codec.interrupted(reaper, Instant::now(), FlacError::Cancelled("stop".into()));
            assert!(matches!(cause, FlacError::Cancelled(reason) if reason == "stop"));
        });
    }

    #[test]
    fn unexpected_wait_failure_still_stops_a_running_codec() {
        assert_codec_stops(|codec, reaper| {
            let result = codec.wait(reaper, || Ok(()), |_| Err(std::io::Error::other("poll failed")));
            assert!(matches!(result, Err(FlacError::System(_))));
        });
    }

    #[test]
    fn panic_during_polling_stops_the_codec_and_preserves_the_panic() {
        for in_guard in [true, false] {
            assert_codec_stops(|codec, reaper| {
                let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    codec.wait(reaper, || {
                        if in_guard {
                            panic!("guard panic");
                        }
                        Ok(())
                    }, |_| panic!("poll panic"))
                })).unwrap_err();
                let expected = if in_guard { "guard panic" } else { "poll panic" };
                assert_eq!(panic.downcast_ref::<&str>(), Some(&expected));
            });
        }
    }

    #[tokio::test]
    async fn reaper_removes_registration_from_the_original_job_on_every_exit() {
        use crate::jobs::{JobKind, JobMeta, JobQueue};
        let queue = JobQueue::new();
        for case in ["exited", "lost", "poll-error"] {
            let (cleaned, ready) = tokio::sync::oneshot::channel();
            let (resume, cancelled) = std::sync::mpsc::channel();
            let (finished, result) = tokio::sync::oneshot::channel();
            let job = queue.enqueue(JobMeta::new(JobKind::Render, None), Box::new(move |_| {
                let work = tempfile::tempdir().unwrap();
                let path = work.path().to_owned();
                let reaper = match case {
                    "lost" => Codec::reaper_with_poll(|_| {
                        #[cfg(windows)]
                        let code = windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE as i32;
                        #[cfg(not(windows))]
                        let code = libc::ECHILD;
                        Err(std::io::Error::from_raw_os_error(code))
                    }),
                    "poll-error" => Codec::reaper_with_poll(|_| Err(std::io::Error::other("poll failed"))),
                    _ => Codec::reaper(),
                }.unwrap();
                let spawn = |mode| {
                    let mut command = fake(mode);
                    command.stdout(Stdio::null()).stderr(Stdio::null());
                    dub_core::proc::dies_with_parent(&mut command).spawn().unwrap()
                };
                let mut child = spawn(if case == "poll-error" { "hang" } else { "reject" });
                if case != "poll-error" {
                    child.wait().unwrap();
                }
                // A separate live test PID makes a stale registration observable
                // through cancellation without relying on OS PID reuse.
                let mut sentinel = spawn("hang");
                let tracked = dub_core::proc::track(sentinel.id());
                reaper.send(Codec { child, tracked, _files: work }).unwrap();
                let until = Instant::now() + Duration::from_secs(5);
                while path.exists() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(10));
                }
                cleaned.send(()).unwrap();
                let resumed = cancelled.recv_timeout(Duration::from_secs(5)).is_ok();
                std::thread::sleep(Duration::from_millis(100));
                let alive = sentinel.try_wait().unwrap().is_none();
                if alive {
                    sentinel.kill().unwrap();
                }
                sentinel.wait().unwrap();
                finished.send(resumed && alive && !path.exists()).unwrap();
                crate::jobs::check_cancelled()?;
                Ok(serde_json::Value::Null)
            })).await.unwrap();
            ready.await.unwrap();
            queue.cancel(&job).await.unwrap();
            resume.send(()).unwrap();
            assert!(result.await.unwrap(), "{case}");
        }
    }

    #[test]
    fn exhausted_foreground_cleanup_hands_off_the_child_and_its_files() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().to_owned();
        let reaper = Codec::reaper().unwrap();
        let mut command = fake("hang");
        command.stdout(Stdio::null()).stderr(Stdio::null());
        let child = dub_core::proc::dies_with_parent(&mut command).spawn().unwrap();
        let tracked = dub_core::proc::track(child.id());
        let codec = Codec { child, tracked, _files: work };
        assert!(matches!(codec.terminate(reaper, Instant::now()), Err(FlacError::System(message))
            if message.contains("cleanup pending")));
        let until = Instant::now() + Duration::from_secs(5);
        while path.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!path.exists());
    }

    #[test]
    fn valid_bits_do_not_identify_packed_pcm_width() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.wav");
        let mut bytes = b"RIFF\x34\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        bytes.extend(16000u32.to_le_bytes());
        bytes.extend(64000u32.to_le_bytes());
        bytes.extend(4u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend_from_slice(b"data\x10\0\0\0");
        for payload in [8, 16] {
            bytes.resize(44 + payload, 0);
            std::fs::write(&path, &bytes).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            assert!(matches!(scan_pcm::<2>(&path, 16000, 4..=4, deadline, &|| Ok(()), |_, _| unreachable!()),
                Err(FlacError::Decode(_))));
        }
    }

    #[test]
    fn verified_decode_rejects_same_length_pcm_replacement() {
        let audio = temporary_flac(&[0.25; 2400], 24000, &|| Ok(())).unwrap();
        let mut bytes = std::fs::read(&audio.decoded).unwrap();
        *bytes.last_mut().unwrap() ^= 0x40;
        std::fs::write(&audio.decoded, bytes).unwrap();
        audio.verify_encoded(|| Ok(())).unwrap();
        assert!(matches!(audio.verify_decoded(|| Ok(())), Err(FlacError::Decode(_))));
    }

    #[test]
    fn vad_pcm_reader_preserves_failure_categories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vad.wav");
        let read = |deadline, guard: &dyn Fn() -> Result<(), String>| {
            scan_pcm::<2>(&path, 16000, 100..=101, deadline, guard, |_, _| Ok(()))
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(matches!(read(deadline, &|| Ok(())), Err(FlacError::System(_))));
        std::fs::write(&path, b"RIFF").unwrap();
        assert!(matches!(read(deadline, &|| Ok(())), Err(FlacError::Decode(_))));
        assert!(matches!(read(Instant::now(), &|| Ok(())), Err(FlacError::Timeout)));
        assert!(matches!(read(deadline, &|| Err("stop".into())), Err(FlacError::Cancelled(_))));
    }

    #[test]
    fn missing_output_is_system_failure_but_incomplete_wav_headers_are_rejected_audio() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("decoded.wav");
        let deadline = Instant::now() + Duration::from_secs(5);
        let verify = || verify_pcm(&path, 24000, &[0.25], deadline, &|| Ok(()));
        assert!(matches!(verify(), Err(FlacError::System(_))));
        for bytes in [&b""[..], b"RIFF\x40\0", b"RIFF\x40\0\0\0WAVEJUNK\x10\0\0\0abc"] {
            std::fs::write(&path, bytes).unwrap();
            assert!(matches!(verify(), Err(FlacError::Decode(_))), "{bytes:?}");
        }
    }

    #[test]
    fn staging_observes_cancellation_before_the_next_pcm_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stage.wav");
        let mut samples = vec![0.25; 8192];
        samples[4096] = f32::NAN;
        let polls = std::cell::Cell::new(0);
        let cancel = || {
            polls.set(polls.get() + 1);
            if polls.get() == 3 { Err("stop staging".into()) } else { Ok(()) }
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(matches!(stage_pcm(&path, &samples, 24000, Instant::now(), &|| Ok(())), Err(FlacError::Timeout)));
        assert!(!path.exists());
        assert!(matches!(stage_pcm(&path, &samples, 24000, deadline, &cancel),
            Err(FlacError::Cancelled(reason)) if reason == "stop staging"));
        assert!(matches!(stage_pcm(&path, &samples, 24000, deadline, &|| Ok(())), Err(FlacError::Encode(_))));
    }

    #[test]
    fn streaminfo_must_describe_the_encoded_pcm() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(verify_streaminfo(&dir.path().join("missing.flac"), 24000, 2400),
            Err(FlacError::System(_))));
        let audio = temporary_flac(&[0.125; 2400], 24000, &|| Ok(())).unwrap();
        let original = std::fs::read(audio.path()).unwrap();
        for (offset, mask) in [(0, 1), (4, 1), (7, 1), (18, 1), (20, 2), (21, 16), (25, 1)] {
            let mut changed = original.clone();
            changed[offset] ^= mask;
            std::fs::write(audio.path(), changed).unwrap();
            assert!(matches!(verify_streaminfo(audio.path(), 24000, 2400), Err(FlacError::Encode(_))), "{offset}");
        }
        for (offset, bounds) in [
            (8, &[0, 15][..]), (8, &[0, 32, 0, 16]), (12, &[0, 0, 2, 0, 0, 1]),
        ] {
            let mut changed = original.clone();
            changed[offset..offset + bounds.len()].copy_from_slice(bounds);
            std::fs::write(audio.path(), changed).unwrap();
            assert!(matches!(verify_streaminfo(audio.path(), 24000, 2400), Err(FlacError::Encode(_))));
        }
        std::fs::write(audio.path(), &original[..41]).unwrap();
        assert!(matches!(verify_streaminfo(audio.path(), 24000, 2400), Err(FlacError::Encode(_))));
    }

    #[test]
    fn native_round_trip_saturates_before_encoding_and_only_then_reduces_for_qc() {
        let step = 1.0f32 / 8_388_608.0;
        let samples = [-2.0, -1.0, -step, 0.0, 0.25, step, 1.0, 2.0].repeat(300);
        let audio = temporary_flac(&samples, 24000, &|| Ok(())).unwrap();
        let mut source = hound::WavReader::open(audio._work.path().join("source.wav")).unwrap();
        assert_eq!(source.spec().bits_per_sample, 24);
        assert_eq!(source.samples::<i32>().collect::<Result<Vec<_>, _>>().unwrap(),
            [-8_388_608, -8_388_608, -1, 0, 2_097_152, 1, 8_388_607, 8_388_607].repeat(300));
        let mut native = hound::WavReader::open(audio._work.path().join("native.wav")).unwrap();
        assert_eq!(native.samples::<i32>().map(|v| (v.unwrap() >> 16) as i16).collect::<Vec<_>>(),
            [i16::MIN, i16::MIN, -1, 0, 8192, 0, i16::MAX, i16::MAX].repeat(300));
        let ordinary = audio._work.path().join("ordinary.wav");
        super::super::extract_audio(audio.path(), &ordinary, 24000, 1).unwrap();
        let read = |path: &Path| hound::WavReader::open(path).unwrap().into_samples::<i16>()
            .collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(read(&audio.decoded), read(&ordinary));
    }

    #[test]
    fn native_verification_rejects_even_a_single_changed_pcm24_level() {
        let samples = vec![0.25; 2400];
        let audio = temporary_flac(&samples, 24000, &|| Ok(())).unwrap();
        let path = audio._work.path().join("native.wav");
        let deadline = Instant::now() + Duration::from_secs(5);
        let verify = || verify_pcm(&path, 24000, &samples, deadline, &|| Ok(()));
        verify().unwrap();
        let mut qc = hound::WavReader::open(&audio.decoded).unwrap();
        assert_eq!(qc.samples::<i16>().collect::<Result<Vec<_>, _>>().unwrap(), vec![8192; samples.len()]);
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 4;
        for delta in [-256, -1, 1, 256] {
            bytes[last..].copy_from_slice(&((2_097_152i32 + delta) << 8).to_le_bytes());
            std::fs::write(&path, &bytes).unwrap();
            assert!(matches!(verify(), Err(FlacError::Decode(message)) if message.contains("round-trip mismatch")));
        }
        bytes[last..].copy_from_slice(&(2_097_152i32 << 8).to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        std::fs::write(&path, bytes).unwrap();
        assert!(matches!(verify(), Err(FlacError::Decode(message)) if message.contains("excess PCM")));
    }

    #[test]
    fn full_native_stream_is_required_even_with_a_valid_header() {
        let samples = vec![0.25; 24000];
        assert!(matches!(temporary_flac(&[], 24000, &|| Ok(())), Err(FlacError::Encode(_))));
        let audio = temporary_flac(&samples, 24000, &|| Ok(())).unwrap();
        let path = audio._work.path().join("native.wav");
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(verify_pcm(&path, 16000, &samples, deadline, &|| Ok(())).is_err());
        assert!(verify_pcm(&path, 24000, &samples[1..], deadline, &|| Ok(())).is_err());
        assert!(matches!(verify_pcm(&path, 24000, &samples, Instant::now(), &|| Ok(())), Err(FlacError::Timeout)));
        let polls = std::cell::Cell::new(0);
        let cancel_during_scan = || {
            polls.set(polls.get() + 1);
            if polls.get() == 3 { Err("stop scan".into()) } else { Ok(()) }
        };
        assert!(matches!(verify_pcm(&path, 24000, &samples, deadline, &cancel_during_scan),
            Err(FlacError::Cancelled(reason)) if reason == "stop scan"));
        let measurement = |guard: &dyn Fn() -> Result<(), String>| {
            scan_pcm::<2>(&audio.decoded, 24000, 24000..=24000, deadline, guard, |_, _| Ok(()))
        };
        polls.set(0);
        assert!(matches!(measurement(&cancel_during_scan),
            Err(FlacError::Cancelled(reason)) if reason == "stop scan"));
        let qc = std::fs::OpenOptions::new().write(true).open(&audio.decoded).unwrap();
        qc.set_len(qc.metadata().unwrap().len() - 2).unwrap();
        drop(qc);
        assert!(matches!(measurement(&|| Ok(())), Err(FlacError::Decode(_))));
        assert!(matches!(audio.verify_decoded(|| Ok(())), Err(FlacError::Decode(_))));
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(file.metadata().unwrap().len() - 1).unwrap();
        drop(file);
        assert!(matches!(verify_pcm(&path, 24000, &samples, deadline, &|| Ok(())), Err(FlacError::Decode(_))));
        let file = std::fs::OpenOptions::new().write(true).open(audio.path()).unwrap();
        file.set_len(file.metadata().unwrap().len() - 8).unwrap();
        drop(file);
        assert!(matches!(audio.verify_encoded(|| Ok(())), Err(FlacError::Encode(_))));
        let partial = path.with_file_name("partial.wav");
        let result = decode_flac(audio.path(), &partial, Instant::now() + Duration::from_secs(5), &|| Ok(()), audio._work.clone())
            .and_then(|_| verify_pcm(&partial, 24000, &samples, deadline, &|| Ok(())));
        assert!(matches!(result, Err(FlacError::Decode(_))), "{result:?}");
        drop(audio);
        assert!(!path.exists());
    }
}
