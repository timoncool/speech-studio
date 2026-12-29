//! Standalone VoxCPM 1.5 experiment; see docs/voxcpm-native.md.
//! Adapted from Code-Explode-Studios/speech-studio@ac7c1733e221298af23ff4d5e2daa3e892b434ae
//! MIT, Copyright (c) 2026 Nerual Dreming (timoncool). See LICENSE.

#[path = "../src/voxcpm_native.rs"]
mod voxcpm_native;

use anyhow::{bail, ensure, Context, Result};
use std::path::PathBuf;
use std::time::Duration;
use voxcpm_native::Request;

const USAGE: &str = "Usage: voxcpm_native_smoke <exe> <gguf> <output.wav> <auto|cpu|cuda|vulkan> <text> \
    [<reference.wav> <transcript>] [--timeout-secs N] [--cfg N] [--steps N] [--threads N]";

fn parse(args: &[String]) -> Result<Request> {
    let [exe, model, output, backend, text, tail @ ..] = args else {
        bail!(USAGE);
    };
    ensure!(
        args.iter().all(|arg| !arg.trim().is_empty() && !arg.contains('\0')),
        "Arguments must not be blank or contain NUL"
    );
    let backend = match backend.as_str() {
        "auto" => "auto",
        "cpu" => "cpu",
        "cuda" => "cuda",
        "vulkan" => "vulkan",
        _ => bail!("Expected backend auto, cpu, cuda or vulkan"),
    };
    let (reference, mut options) = match tail {
        [path, transcript, rest @ ..] if !path.starts_with("--") => {
            ensure!(!transcript.starts_with("--"), "Missing reference transcript");
            (Some((PathBuf::from(path), transcript.clone())), rest)
        }
        [path, ..] if !path.starts_with("--") => bail!("Missing reference transcript"),
        _ => (None, tail),
    };
    let mut timeout = None;
    let mut cfg = None;
    let mut steps = None;
    let mut threads = None;
    while let [flag, value, rest @ ..] = options {
        match flag.as_str() {
            "--timeout-secs" if timeout.is_none() => {
                timeout = Some(value.parse::<u32>().context("Invalid timeout in seconds")?);
            }
            "--cfg" if cfg.is_none() => cfg = Some(value.parse::<f32>().context("Invalid CFG")?),
            "--steps" if steps.is_none() => steps = Some(value.parse::<u32>().context("Invalid steps")?),
            "--threads" if threads.is_none() => {
                threads = Some(value.parse::<i32>().context("Invalid thread count")?);
            }
            _ => bail!("Unknown or duplicate option. {USAGE}"),
        }
        options = rest;
    }
    ensure!(options.is_empty(), "Missing option value. {USAGE}");
    let timeout = timeout.unwrap_or(300);
    let cfg = cfg.unwrap_or(2.0);
    let steps = steps.unwrap_or(10);
    let threads = match threads {
        Some(n) => n,
        None => i32::try_from(std::thread::available_parallelism()?.get())?,
    };
    ensure!(timeout > 0, "Timeout must be positive");
    ensure!((1.0..=3.0).contains(&cfg), "CFG must be in 1..=3");
    ensure!((4..=30).contains(&steps), "Steps must be in 4..=30");
    ensure!(threads > 0, "Threads must be in 1..=2147483647");
    Ok(Request {
        executable: exe.into(),
        model: model.into(),
        output: output.into(),
        backend,
        text: text.clone(),
        reference,
        timeout: Duration::from_secs(timeout.into()),
        cfg,
        steps,
        threads,
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| anyhow::anyhow!("Expected Unicode arguments")))
        .collect::<Result<Vec<_>>>()?;
    let request = parse(&args)?;
    let generated = request.prepare()?.run(tokio::signal::ctrl_c()).await?;
    println!("WAV: {} (mono 44100 Hz)", request.output.display());
    println!("Audio duration: {:.3} s", generated.audio_seconds);
    println!("Cold generation (startup and model load included): {:.3} s", generated.elapsed.as_secs_f64());
    println!("Real-time factor: {:.3}", generated.real_time_factor);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(extra: &[&str]) -> Vec<String> {
        ["tts.exe", "model.gguf", "out.wav", "cpu", "Hello"]
            .iter()
            .chain(extra)
            .map(|arg| arg.to_string())
            .collect()
    }

    #[test]
    fn original_calls_and_control_boundaries() {
        let plain = parse(&arguments(&[])).unwrap();
        assert!(plain.reference.is_none());
        assert_eq!((plain.cfg, plain.steps), (2.0, 10));
        assert_eq!(plain.timeout, Duration::from_secs(300));
        assert_eq!(plain.threads as usize, std::thread::available_parallelism().unwrap().get());
        let clone = parse(&arguments(&["ref.wav", "Exact words"])).unwrap();
        assert_eq!(clone.reference, Some(("ref.wav".into(), "Exact words".into())));
        let low = parse(&arguments(&[
            "ref.wav", "Words", "--cfg", "1", "--steps", "4", "--threads", "1", "--timeout-secs", "1",
        ])).unwrap();
        assert_eq!((low.cfg, low.steps, low.threads), (1.0, 4, 1));
        assert_eq!(low.timeout, Duration::from_secs(1));
        let high = parse(&arguments(&["--steps", "30", "--threads", "2147483647", "--cfg", "3"])).unwrap();
        assert_eq!((high.cfg, high.steps, high.threads), (3.0, 30, i32::MAX));
    }

    #[test]
    fn rejects_missing_blank_and_invalid_arguments() {
        let mut args = arguments(&["ref.wav", "Words"]);
        for n in 0..5 {
            assert!(parse(&args[..n]).is_err());
        }
        for index in 0..args.len() {
            let mut blank = args.clone();
            blank[index] = "  ".into();
            assert!(parse(&blank).is_err());
        }
        args[3] = "gpu".into();
        assert!(parse(&args).is_err());
        for flag in ["--cfg", "--steps", "--threads", "--timeout-secs"] {
            for value in ["", "abc", "0", "-1", "NaN", "inf"] {
                assert!(parse(&arguments(&[flag, value])).is_err());
            }
            assert!(parse(&arguments(&[flag])).is_err());
        }
        for extra in [
            &["ref.wav"][..],
            &["ref.wav", "--cfg", "2"],
            &["--unknown", "1"],
            &["--steps", "4", "--steps", "5"],
            &["--cfg", "0.9"],
            &["--cfg", "3.1"],
            &["--steps", "3"],
            &["--steps", "31"],
            &["--threads", "2147483648"],
        ] {
            assert!(parse(&arguments(extra)).is_err(), "{extra:?}");
        }
    }
}
