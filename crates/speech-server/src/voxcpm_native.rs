//! Experimental, cold-process adapter for bluryar/VoxCPM.cpp's voxcpm_tts.
//! Adapted from Code-Explode-Studios/speech-studio@ac7c1733e221298af23ff4d5e2daa3e892b434ae
//! MIT, Copyright (c) 2026 Nerual Dreming (timoncool). See LICENSE.

use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::FutureExt;
use hound::{SampleFormat, WavReader};
use std::fs::File;
use std::future::Future;
use std::io::{self, BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tempfile::{NamedTempFile, TempDir};
use tokio::process::{Child, Command};

pub struct Request {
    pub executable: PathBuf,
    pub model: PathBuf,
    pub output: PathBuf,
    pub backend: &'static str,
    pub text: String,
    pub reference: Option<(PathBuf, String)>,
    pub timeout: Duration,
    pub cfg: f32,
    pub steps: u32,
    pub threads: i32,
}

#[derive(Debug)]
pub struct Generated {
    pub audio_seconds: f64,
    pub elapsed: Duration,
    pub real_time_factor: f64,
}

pub struct Prepared {
    command: Command,
    timeout: Duration,
    scratch: TempDir,
    staged: NamedTempFile,
    destination: PathBuf,
}

impl Request {
    pub fn prepare(&self) -> Result<Prepared> {
        let executable = self.executable.canonicalize().context("Cannot locate voxcpm_tts")?;
        ensure!(executable.is_file(), "Expected a local executable file");
        #[cfg(windows)]
        ensure!(
            executable.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
            "Expected a native .exe, not a script"
        );
        let model = self.model.canonicalize().context("Cannot locate VoxCPM GGUF")?;
        check_gguf(&model)?;
        let destination = std::path::absolute(&self.output).context("Invalid output path")?;
        ensure!(!destination.try_exists()?, "Refusing to overwrite existing output");
        let parent = destination.parent().context("Missing output directory")?;
        let staged = NamedTempFile::new_in(parent).context("Cannot stage WAV beside destination")?;
        let scratch = tempfile::tempdir().context("Cannot create temporary VoxCPM directory")?;
        let mut command = Command::new(executable);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .arg("--model-path").arg(model)
            .arg("--backend").arg(self.backend)
            .arg("--threads").arg(self.threads.to_string())
            .arg("--text").arg(&self.text)
            .arg("--output").arg(scratch.path().join("generated.wav"))
            .arg("--cfg-value").arg(self.cfg.to_string())
            .arg("--inference-timesteps").arg(self.steps.to_string());
        if let Some((path, transcript)) = &self.reference {
            let path = path.canonicalize().context("Cannot locate reference WAV")?;
            ensure!(path.is_file(), "Expected a reference WAV file");
            check_wav(File::open(&path).context("Cannot open reference WAV")?, false)
                .context("Invalid reference WAV")?;
            command.arg("--prompt-audio").arg(path).arg("--prompt-text").arg(transcript);
        }
        Ok(Prepared { command, timeout: self.timeout, scratch, staged, destination })
    }
}

fn check_gguf(path: &Path) -> Result<()> {
    ensure!(
        path.is_file() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gguf")),
        "Expected a .gguf model file"
    );
    let mut file = File::open(path).context("Cannot open GGUF")?;
    let mut header = [0; 24];
    file.read_exact(&mut header).context("Incomplete GGUF header")?;
    let version = u32::from_le_bytes(header[4..8].try_into()?);
    let tensors = u64::from_le_bytes(header[8..16].try_into()?);
    let metadata = u64::from_le_bytes(header[16..].try_into()?);
    ensure!(
        &header[..4] == b"GGUF" && matches!(version, 2 | 3)
            && tensors > 0 && metadata > 0 && file.metadata()?.len() > 24,
        "Invalid or unsupported GGUF header"
    );
    Ok(())
}

fn check_wav(file: impl Read, generated: bool) -> Result<f64> {
    let mut reader = WavReader::new(BufReader::new(file))?;
    let spec = reader.spec();
    ensure!(spec.channels > 0 && spec.sample_rate > 0, "Invalid WAV format");
    if generated {
        ensure!(spec.channels == 1 && spec.sample_rate == 44_100, "Expected mono 44100 Hz");
    }
    match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, 8 | 16 | 24 | 32) => {
            for sample in reader.samples::<i32>() {
                sample?;
            }
        }
        (SampleFormat::Float, 32) => {
            for sample in reader.samples::<f32>() {
                ensure!(sample?.is_finite(), "Non-finite WAV sample");
            }
        }
        _ => bail!("Unsupported WAV sample format"),
    }
    let seconds = f64::from(reader.duration()) / f64::from(spec.sample_rate);
    ensure!(seconds.is_finite() && seconds > 0.0, "Empty or invalid WAV duration");
    Ok(seconds)
}

impl Prepared {
    pub async fn run(mut self, cancel: impl Future<Output = io::Result<()>>) -> Result<Generated> {
        tokio::pin!(cancel);
        // Register Ctrl+C before spawning, including when cancellation is already pending.
        if let Some(signal) = cancel.as_mut().now_or_never() {
            signal.context("Cannot listen for Ctrl+C")?;
            bail!("VoxCPM generation cancelled");
        }
        let start = Instant::now();
        let mut child = self.command.spawn().context("Failed to start voxcpm_tts")?;
        let elapsed = wait_for_exit(&mut child, start, self.timeout, cancel.as_mut()).await?;

        // Validate the exact bytes to be published, not a path the engine can still change.
        let path = self.scratch.path().join("generated.wav");
        ensure!(path.is_file(), "Missing VoxCPM output WAV");
        let mut wav = File::open(path).context("Cannot open generated WAV")?;
        io::copy(&mut wav, &mut self.staged).context("Cannot stage generated WAV")?;
        self.staged.rewind()?;
        let audio_seconds = check_wav(&mut self.staged, true).context("Invalid generated WAV")?;
        let real_time_factor = elapsed.as_secs_f64() / audio_seconds;
        ensure!(real_time_factor.is_finite(), "Invalid real-time factor");
        if let Some(signal) = cancel.now_or_never() {
            signal.context("Cannot listen for Ctrl+C")?;
            bail!("VoxCPM generation cancelled");
        }
        self.staged.persist_noclobber(self.destination)
            .map_err(|err| err.error)
            .context("Cannot publish WAV without overwriting")?;
        Ok(Generated { audio_seconds, elapsed, real_time_factor })
    }
}

async fn wait_for_exit(
    child: &mut Child,
    start: Instant,
    timeout: Duration,
    cancel: impl Future<Output = io::Result<()>>,
) -> Result<Duration> {
    let failure = tokio::select! {
        biased;
        signal = cancel => match signal {
            Ok(()) => anyhow!("VoxCPM generation cancelled"),
            Err(error) => anyhow!(error).context("Cannot listen for Ctrl+C"),
        },
        _ = tokio::time::sleep_until((start + timeout).into()) => anyhow!("VoxCPM generation timed out"),
        result = child.wait() => match result {
            Ok(status) => {
                let elapsed = start.elapsed();
                ensure!(elapsed < timeout, "VoxCPM generation timed out");
                ensure!(status.success(), "voxcpm_tts exited with {status}");
                return Ok(elapsed);
            }
            Err(error) => anyhow!(error).context("Cannot wait for voxcpm_tts"),
        },
    };
    let kill = child.start_kill();
    let wait = child.wait().await;
    if let Err(error) = kill {
        bail!("{failure:#}; cannot stop voxcpm_tts: {error}; wait: {wait:?}");
    }
    wait.with_context(|| format!("{failure:#}; cannot reap voxcpm_tts"))?;
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hound::{WavSpec, WavWriter};
    use std::fs;
    use std::future::pending;
    use std::io::Cursor;

    fn wav<T: hound::Sample + Copy>(rate: u32, channels: u16, format: SampleFormat, samples: &[T]) -> Vec<u8> {
        let spec = WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: (std::mem::size_of::<T>() * 8) as u16,
            sample_format: format,
        };
        let mut bytes = Cursor::new(Vec::new());
        let mut writer = WavWriter::new(&mut bytes, spec).unwrap();
        for &sample in samples {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        bytes.into_inner()
    }

    #[test]
    fn checks_all_samples_and_output_format() {
        let pcm = wav(44100, 1, SampleFormat::Int, &[0_i16, 16384]);
        let float = wav(44100, 1, SampleFormat::Float, &[0.0_f32, -0.5]);
        for bytes in [&pcm, &float] {
            assert_eq!(check_wav(&bytes[..], true).unwrap(), 2.0 / 44100.0);
            assert!(check_wav(&bytes[..bytes.len() - 1], true).is_err());
        }
        for bad in [
            b"not WAV".to_vec(),
            wav::<i16>(44100, 1, SampleFormat::Int, &[]),
            wav(44100, 1, SampleFormat::Float, &[0.5, f32::NAN]),
            wav(44100, 1, SampleFormat::Float, &[f32::INFINITY]),
            wav(44100, 2, SampleFormat::Int, &[0_i16, 1]),
            wav(16000, 1, SampleFormat::Int, &[1_i16]),
        ] {
            assert!(check_wav(&bad[..], true).is_err());
        }
    }

    fn fixture(dir: &Path, backend: &str) -> Request {
        let model = dir.join("модель 1 & 2.gguf");
        let mut header = b"GGUF".to_vec();
        header.extend(3_u32.to_le_bytes());
        header.extend(1_u64.to_le_bytes());
        header.extend(1_u64.to_le_bytes());
        header.extend([0; 64]);
        fs::write(&model, header).unwrap();
        crate::parse(&[
            std::env::current_exe().unwrap().to_str().unwrap().into(),
            model.to_str().unwrap().into(),
            dir.join("voice out.wav").to_str().unwrap().into(),
            backend.into(),
            "Привет, 世界 & \"hello\" | $x; %PATH%".into(),
            "--threads".into(), "25".into(),
            "--cfg".into(), "2.5".into(),
            "--steps".into(), "12".into(),
        ]).unwrap()
    }

    #[test]
    fn separate_arguments_for_each_device_with_and_without_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("голос & звук.wav");
        fs::write(&reference, wav(16000, 1, SampleFormat::Int, &[1_i16])).unwrap();
        let transcript = "Точные слова & \"quotes\" * $HOME";
        for backend in ["auto", "cpu", "cuda", "vulkan"] {
            let mut request = fixture(dir.path(), backend);
            for cloning in [false, true] {
                if cloning {
                    request.reference = Some((reference.clone(), transcript.into()));
                }
                let prepared = request.prepare().unwrap();
                let scratch = prepared.scratch.path().join("generated.wav");
                let model = request.model.canonicalize().unwrap();
                let prompt = reference.canonicalize().unwrap();
                let mut expected = vec![
                    "--model-path", model.to_str().unwrap(),
                    "--backend", backend,
                    "--threads", "25",
                    "--text", &request.text,
                    "--output", scratch.to_str().unwrap(),
                    "--cfg-value", "2.5",
                    "--inference-timesteps", "12",
                ];
                if cloning {
                    expected.extend(["--prompt-audio", prompt.to_str().unwrap(), "--prompt-text", transcript]);
                }
                let command = prepared.command.as_std();
                assert_eq!(command.get_program(), request.executable.canonicalize().unwrap().as_os_str());
                assert!(command.get_args().eq(expected.iter().map(std::ffi::OsStr::new)));
            }
        }
    }

    #[test]
    fn rejects_bad_files_before_launch() {
        let dir = tempfile::tempdir().unwrap();
        let mut request = fixture(dir.path(), "cpu");
        let executable = request.executable.clone();
        request.executable = dir.path().join("missing.exe");
        assert!(request.prepare().is_err());
        request.executable = executable;
        request.reference = Some((dir.path().join("missing.wav"), "Words".into()));
        assert!(request.prepare().is_err());
        request.reference = Some((request.model.clone(), "Words".into()));
        assert!(request.prepare().is_err());
        request.reference = None;
        let model = request.model.clone();
        request.model = dir.path().join("missing.gguf");
        assert!(request.prepare().is_err());
        request.model = model.with_extension("pt");
        fs::copy(&model, &request.model).unwrap();
        assert!(request.prepare().is_err());
        request.model = model;
        for bad in [&b"GGUF"[..], &[0_u8; 64]] {
            fs::write(&request.model, bad).unwrap();
            assert!(request.prepare().is_err());
        }
        assert!(!request.output.exists());
    }

    #[test]
    #[ignore = "bounded helper launched by the lifecycle tests"]
    fn native_child() {
        match std::env::var("VOXCPM_TEST_MODE").unwrap().as_str() {
            "sleep" => std::thread::sleep(Duration::from_secs(10)),
            "exit" => {
                eprintln!("private diagnostic");
                std::process::exit(23);
            }
            "missing" => {}
            mode => {
                let path = std::env::var_os("VOXCPM_TEST_OUTPUT").unwrap();
                let bytes = match mode {
                    "invalid" => b"not a WAV".to_vec(),
                    "valid" => wav(44100, 1, SampleFormat::Int, &[1_i16; 441]),
                    _ => panic!("unexpected test mode"),
                };
                fs::write(path, bytes).unwrap();
            }
        }
    }

    fn helper(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "voxcpm_native::tests::native_child", "--ignored", "--nocapture"])
            .env("VOXCPM_TEST_MODE", mode)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }

    fn prepared_helper(request: &Request, mode: &str) -> Prepared {
        let mut prepared = request.prepare().unwrap();
        let mut command = helper(mode);
        command.env("VOXCPM_TEST_OUTPUT", prepared.scratch.path().join("generated.wav"));
        prepared.command = command;
        prepared
    }

    #[tokio::test]
    async fn interruptions_kill_and_reap_the_child() {
        for reason in ["timed out", "cancelled", "Cannot listen"] {
            let mut child = helper("sleep").spawn().unwrap();
            let cancel = async {
                match reason {
                    "timed out" => pending().await,
                    "cancelled" => Ok(()),
                    _ => Err(io::Error::other("signal failure")),
                }
            };
            let error = wait_for_exit(&mut child, Instant::now(), Duration::from_millis(50), cancel)
                .await.unwrap_err();
            assert!(error.to_string().contains(reason), "{error:#}");
            assert!(child.id().is_none(), "child was not reaped");
            assert!(!child.try_wait().unwrap().unwrap().success());
        }
    }

    #[tokio::test]
    async fn failures_leave_no_output_and_allow_retry() {
        let dir = tempfile::tempdir().unwrap();
        let request = fixture(dir.path(), "cpu");
        for (mode, reason) in [
            ("spawn", "Failed to start"),
            ("exit", "exited with"),
            ("missing", "Missing VoxCPM output"),
            ("invalid", "Invalid generated WAV"),
        ] {
            let mut prepared = prepared_helper(&request, mode);
            if mode == "spawn" {
                prepared.command = Command::new(dir.path().join("missing.exe"));
            }
            let scratch = prepared.scratch.path().to_owned();
            let stage = prepared.staged.path().to_owned();
            let error = prepared.run(pending()).await.unwrap_err();
            let message = format!("{error:#}");
            assert!(message.contains(reason), "{message}");
            assert!(!message.contains("private diagnostic") && !message.contains(&request.text));
            assert!(!request.output.exists() && !scratch.exists() && !stage.exists());
        }
        let generated = prepared_helper(&request, "valid").run(pending()).await.unwrap();
        assert_eq!(generated.audio_seconds, 0.01);
        assert!(generated.real_time_factor.is_finite());
        assert_eq!(fs::read(&request.output).unwrap(), wav(44100, 1, SampleFormat::Int, &[1_i16; 441]));
    }

    #[tokio::test]
    async fn refuses_existing_output_even_if_created_after_preparation() {
        let dir = tempfile::tempdir().unwrap();
        let request = fixture(dir.path(), "cpu");
        let prepared = prepared_helper(&request, "valid");
        fs::write(&request.output, b"existing").unwrap();
        assert!(request.prepare().is_err());
        let error = prepared.run(pending()).await.unwrap_err();
        assert!(error.to_string().contains("Cannot publish"), "{error:#}");
        assert_eq!(fs::read(&request.output).unwrap(), b"existing");
    }
}
