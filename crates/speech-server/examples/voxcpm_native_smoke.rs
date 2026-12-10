//! Windows-friendly command-line smoke test for the experimental native adapter.
//! Run: cargo run -p speech-server --release --example voxcpm_native_smoke -- <exe> <gguf> <output.wav> <backend> <text> [<reference.wav> <transcript>]
use anyhow::{bail, Context, Result};
use speech_server::voxcpm_native::{Backend, NativeConfig, Request};
use std::{io::Write, path::PathBuf};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 5 && args.len() != 7 {
        bail!("Usage: voxcpm_native_smoke <exe> <gguf> <output.wav> <auto|cpu|cuda|vulkan> <text> [<reference.wav> <transcript>]");
    }
    let backend = match args[3].as_str() {
        "auto" => Backend::Auto, "cpu" => Backend::Cpu, "cuda" => Backend::Cuda, "vulkan" => Backend::Vulkan,
        _ => bail!("Unknown backend: {}", args[3]),
    };
    let config = NativeConfig {
        executable: PathBuf::from(&args[0]), model: PathBuf::from(&args[1]), backend,
        threads: std::thread::available_parallelism().map(|n| n.get().min(16) as u32).unwrap_or(8),
    };
    let ref_path = args.get(5).map(PathBuf::from);
    let reference = ref_path.as_deref().zip(args.get(6).map(String::as_str));
    let output = PathBuf::from(&args[2]);
    if output.exists() { bail!("Refusing to overwrite {}", output.display()); }
    let generated = config.generate(Request { text: &args[4], reference, cfg: 2.0, steps: 10 })?;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&output)
        .with_context(|| format!("Creating {}", output.display()))?;
    file.write_all(&generated.wav)?;
    println!("WAV: {}", output.display());
    println!("Sample rate: {} Hz", generated.sample_rate);
    println!("Audio duration: {:.3} s", generated.audio_seconds());
    println!("Cold native generation: {:.3} s (includes process startup and model load)", generated.elapsed.as_secs_f64());
    println!("Real-time factor: {:.3}", generated.real_time_factor());
    Ok(())
}
