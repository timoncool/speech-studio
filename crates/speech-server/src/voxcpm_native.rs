//! Experimental native VoxCPM 1.5 adapter, independent of the shared audio.cpp server.
//! Uses bluryar/VoxCPM.cpp's documented voxcpm_tts CLI. No Python runtime.
//! A fresh process is used for each call; timings include model load.
//! Not registered as a production TTS engine until the GPU smoke test passes.

use anyhow::{bail, Context, Result};
use std::{path::{Path, PathBuf}, process::Command, time::{Duration, Instant}};

#[derive(Debug, Clone, Copy)]
pub enum Backend { Auto, Cpu, Cuda, Vulkan }

impl Backend {
    pub fn as_str(self) -> &'static str {
        match self { Self::Auto => "auto", Self::Cpu => "cpu", Self::Cuda => "cuda", Self::Vulkan => "vulkan" }
    }
}

#[derive(Debug, Clone)]
pub struct NativeConfig {
    pub executable: PathBuf,
    pub model: PathBuf,
    pub backend: Backend,
    pub threads: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub text: &'a str,
    pub reference: Option<(&'a Path, &'a str)>,
    pub cfg: f32,
    pub steps: u32,
}

#[derive(Debug)]
pub struct Generated {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
    pub wav: Vec<u8>,
    pub elapsed: Duration,
}

impl Generated {
    pub fn audio_seconds(&self) -> f64 { self.samples.len() as f64 / f64::from(self.sample_rate) }
    pub fn real_time_factor(&self) -> f64 { self.elapsed.as_secs_f64() / self.audio_seconds() }
}

impl NativeConfig {
    /// Run one offline generation. Use a reference WAV and its actual transcript for cloning.
    pub fn generate(&self, request: Request<'_>) -> Result<Generated> {
        validate(request, self.threads)?;
        let exe = self.executable.canonicalize().context("VoxCPM native executable missing")?;
        let model = self.model.canonicalize().context("VoxCPM 1.5 GGUF missing")?;
        if !exe.is_file() || !model.is_file() {
            bail!("VoxCPM executable and model must be files");
        }
        if !model.extension().is_some_and(|s| s.eq_ignore_ascii_case("gguf")) {
            bail!("Expected a native VoxCPM 1.5 GGUF model, not a Python checkpoint");
        }
        let temp = tempfile::tempdir().context("Creating temporary VoxCPM output directory")?;
        let wav_path = temp.path().join("generated.wav");
        let mut cmd = Command::new(&exe);
        cmd.arg("--model-path").arg(&model)
            .arg("--backend").arg(self.backend.as_str())
            .arg("--threads").arg(self.threads.to_string())
            .arg("--text").arg(request.text)
            .arg("--output").arg(&wav_path)
            .arg("--cfg-value").arg(request.cfg.to_string())
            .arg("--inference-timesteps").arg(request.steps.to_string());
        if let Some((path, transcript)) = request.reference {
            let path = path.canonicalize().context("Reference WAV missing")?;
            if !path.is_file() { bail!("Reference WAV must be a file"); }
            // Check the header before invoking the engine; it accepts WAV input.
            hound::WavReader::open(&path).context("Invalid reference WAV")?;
            cmd.arg("--prompt-audio").arg(path).arg("--prompt-text").arg(transcript);
        }
        // No shell interpolation; paths and text remain separate arguments.
        let start = Instant::now();
        let result = cmd.output().context("Starting voxcpm_tts")?;
        let elapsed = start.elapsed();
        if !result.status.success() {
            bail!("voxcpm_tts exited with {}: {}", result.status, String::from_utf8_lossy(&result.stderr).trim());
        }
        let wav = std::fs::read(&wav_path).context("Native engine did not produce a WAV")?;
        let (sample_rate, samples) = decode(&wav)?;
        Ok(Generated { sample_rate, samples, wav, elapsed })
    }
}

fn validate(request: Request<'_>, threads: u32) -> Result<()> {
    if request.text.trim().is_empty() { bail!("Target text is empty"); }
    if threads == 0 { bail!("Threads must be positive"); }
    if !request.cfg.is_finite() || !(1.0..=3.0).contains(&request.cfg) {
        bail!("CFG must be in 1..=3");
    }
    if !(4..=30).contains(&request.steps) { bail!("Inference steps must be in 4..=30"); }
    if let Some((_, transcript)) = request.reference {
        if transcript.trim().is_empty() { bail!("Voice cloning requires the reference transcript"); }
    }
    Ok(())
}

fn decode(wav: &[u8]) -> Result<(u32, Vec<f32>)> {
    let mut reader = hound::WavReader::new(std::io::Cursor::new(wav)).context("Invalid generated WAV")?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_rate != 44_100 {
        bail!("Expected VoxCPM 1.5 mono 44100 Hz; got {} channels at {} Hz", spec.channels, spec.sample_rate);
    }
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<std::result::Result<Vec<_>, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 2_f32.powi(i32::from(spec.bits_per_sample) - 1);
            reader.samples::<i32>().map(|s| s.map(|n| n as f32 / scale)).collect::<std::result::Result<Vec<_>, _>>()?
        }
    };
    if samples.is_empty() || samples.iter().any(|x| !x.is_finite()) {
        bail!("Native engine returned empty or non-finite audio");
    }
    Ok((spec.sample_rate, samples))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_original_app_controls() {
        let req = Request { text: "Hello", reference: None, cfg: 2.0, steps: 10 };
        assert!(validate(req, 8).is_ok());
        assert!(validate(Request { cfg: f32::NAN, ..req }, 8).is_err());
        assert!(validate(Request { steps: 0, ..req }, 8).is_err());
        assert!(validate(Request { text: " ", ..req }, 8).is_err());
        assert!(validate(Request { reference: Some((Path::new("ref.wav"), " ")), ..req }, 8).is_err());
        assert!(validate(req, 0).is_err());
    }

    fn sample_wav(rate: u32, channels: u16) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = hound::WavWriter::new(&mut buf, hound::WavSpec {
                channels, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
            }).unwrap();
            for _ in 0..channels { w.write_sample(16384_i16).unwrap(); }
            w.finalize().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn validates_sample_rate_and_decodes_pcm() {
        let (rate, samples) = decode(&sample_wav(44100, 1)).unwrap();
        assert_eq!(rate, 44100);
        assert_eq!(samples, vec![0.5]);
        assert!(decode(&sample_wav(16000, 1)).is_err());
        assert!(decode(&sample_wav(44100, 2)).is_err());
        assert!(decode(b"not a wav").is_err());
    }
}
