//! Wire contract of ml-rust/voxr 6e48c3f1. Paths and model provenance are checked by the caller.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;

const TARGETS: &str = "q_proj,v_proj";
const EVAL_SEED: u64 = 0xE7A1_5EED;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Device {
    Cpu,
    Cuda,
}

#[derive(Clone, Copy)]
pub(crate) enum Binary {
    CpuOnly,
    CudaEnabled,
}

#[derive(Clone, Copy)]
pub(crate) enum Base<'a> {
    VoxrGgufWithVae(&'a Path),
    Checkpoint { directory: &'a Path, audiovae: &'a Path },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Factors {
    pub(crate) rank: u32,
    pub(crate) alpha: f32,
}

impl Factors {
    fn validate(self) -> Result<()> {
        ensure!(self.rank > 0, "LoRA rank must be positive");
        ensure!(self.alpha.is_finite() && self.alpha > 0.0, "invalid LoRA alpha");
        Ok(())
    }
}

/// Metadata verified for this base and the fixed q_proj,v_proj targets.
#[derive(Clone, Copy)]
pub(crate) struct VerifiedAdapter<'a> {
    pub(crate) path: &'a Path,
    pub(crate) factors: Factors,
}

#[derive(Clone, Copy)]
pub(crate) struct Recipe {
    pub(crate) factors: Factors,
    pub(crate) lr: f64,
    pub(crate) epochs: u32,
    pub(crate) seed: u64,
    pub(crate) max_patches: u32,
}

impl Default for Recipe {
    fn default() -> Self {
        Self {
            factors: Factors { rank: 16, alpha: 32.0 },
            lr: 1e-4,
            epochs: 3,
            seed: 0,
            max_patches: 38,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Finetune<'a> {
    pub(crate) manifest: &'a Path,
    /// After the target patch cap, including the held-out suffix.
    pub(crate) kept_rows: usize,
    pub(crate) eval_rows: usize,
    pub(crate) recipe: Recipe,
}

#[derive(Clone, Copy)]
pub(crate) enum Operation<'a> {
    Train {
        run: Finetune<'a>,
        out: &'a Path,
        activation_checkpointing: bool,
        /// Only adapter weights carry over. The optimizer and step counter start fresh.
        warm_start: Option<VerifiedAdapter<'a>>,
    },
    Eval {
        run: Finetune<'a>,
        adapter: Option<VerifiedAdapter<'a>>,
    },
    Clone {
        text: &'a str,
        seed: u64,
        reference: Option<&'a Path>,
        out: &'a Path,
        adapter: Option<VerifiedAdapter<'a>>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    VoxcpmFinetune,
    VoxcpmClone,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Primary {
    LowestEvalTotal,
    LastEpoch,
}

pub(crate) struct Training {
    pub(crate) out: PathBuf,
    pub(crate) primary: Primary,
    epochs: u32,
    rows: usize,
}

impl Training {
    pub(crate) fn epoch_path(&self, epoch: u32) -> Result<PathBuf> {
        ensure!((1..=self.epochs).contains(&epoch), "epoch out of range");
        epoch_path(&self.out, epoch)
    }
}

fn epoch_path(out: &Path, epoch: u32) -> Result<PathBuf> {
    let mut name = out.file_stem().context("missing output file name")?.to_owned();
    name.push(format!(".epoch{epoch}"));
    if let Some(extension) = out.extension() {
        name.push(".");
        name.push(extension);
    }
    Ok(out.with_file_name(name))
}

struct EvalSpec {
    rows: usize,
    max_patches: u32,
    device: Device,
}

pub(crate) struct Plan {
    pub(crate) tool: Tool,
    pub(crate) args: Vec<OsString>,
    pub(crate) training: Option<Training>,
    eval: Option<EvalSpec>,
}

fn check_path(path: &Path) -> Result<()> {
    // Both examples use std::env::args(), not args_os().
    let value = path.to_str().context("non-Unicode CLI path")?;
    ensure!(!value.trim().is_empty() && !value.contains('\0'), "invalid CLI path");
    Ok(())
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right || (cfg!(windows)
        && Path::new(&left.to_string_lossy().to_lowercase()) == Path::new(&right.to_string_lossy().to_lowercase()))
}

fn check_input(input: &Path, out: &Path, epochs: u32) -> Result<()> {
    ensure!(!same_path(input, out), "output equals input");
    if epochs == 0 {
        return Ok(());
    }
    // Check only the candidate number, without enumerating a potentially large run.
    let stem = if out.extension().is_some() { input.file_stem() } else { input.file_name() };
    let epoch = stem
        .and_then(|name| name.to_str())
        .map(str::to_ascii_lowercase)
        .and_then(|name| name.rsplit_once(".epoch")?.1.parse::<u32>().ok());
    if let Some(epoch) = epoch.filter(|n| (1..=epochs).contains(n)) {
        ensure!(!same_path(input, &epoch_path(out, epoch)?), "epoch output equals input");
    }
    Ok(())
}

pub(crate) fn plan(base: Base<'_>, binary: Binary, device: Device, operation: Operation<'_>) -> Result<Plan> {
    let device_arg = match (device, binary) {
        (Device::Cpu, _) => "cpu",
        (Device::Cuda, Binary::CudaEnabled) => "cuda",
        (Device::Cuda, Binary::CpuOnly) => bail!("CUDA unavailable in CPU-only binary"),
    };
    let (output, epochs) = match operation {
        Operation::Train { out, run, .. } => (Some(out), run.recipe.epochs),
        Operation::Eval { .. } => (None, 0),
        Operation::Clone { out, .. } => (Some(out), 0),
    };
    if let Some(out) = output {
        check_path(out)?;
        ensure!(out.file_name().is_some(), "missing output file name");
    }
    let input = |path: &Path| -> Result<OsString> {
        check_path(path)?;
        if let Some(out) = output {
            check_input(path, out, epochs)?;
        }
        Ok(path.into())
    };
    let mut args: Vec<OsString> = match base {
        Base::VoxrGgufWithVae(path) => vec!["--gguf".into(), input(path)?],
        Base::Checkpoint { directory, audiovae } => {
            if let Some(out) = output {
                for file in ["config.json", "tokenizer.json", "model.safetensors"] {
                    check_input(&directory.join(file), out, epochs)?;
                }
            }
            vec!["--ckpt".into(), input(directory)?, "--audiovae".into(), input(audiovae)?]
        }
    };
    args.extend(["--device", device_arg].map(OsString::from));

    let (run, adapter) = match operation {
        Operation::Clone { text, seed, reference, out, adapter } => {
            ensure!(!text.trim().is_empty() && !text.contains('\0'), "invalid clone text");
            args.extend([
                OsString::from("--text"), text.into(),
                "--seed".into(), seed.to_string().into(),
                "--out".into(), out.into(),
            ]);
            if let Some(path) = reference {
                args.extend(["--ref".into(), input(path)?]);
            }
            if let Some(adapter) = adapter {
                adapter.factors.validate()?;
                args.extend([
                    "--lora".into(), input(adapter.path)?,
                    "--lora-rank".into(), adapter.factors.rank.to_string().into(),
                    "--lora-alpha".into(), adapter.factors.alpha.to_string().into(),
                    "--lora-targets".into(), TARGETS.into(),
                ]);
            }
            return Ok(Plan { tool: Tool::VoxcpmClone, args, training: None, eval: None });
        }
        Operation::Train { run, warm_start, .. } => (run, warm_start),
        Operation::Eval { run, adapter } => (run, adapter),
    };
    let recipe = run.recipe;
    recipe.factors.validate()?;
    ensure!(recipe.lr.is_finite() && recipe.lr > 0.0, "invalid learning rate");
    ensure!(recipe.epochs > 0 && recipe.max_patches > 0, "epochs and max-patches must be positive");
    ensure!(run.kept_rows > 0, "empty filtered manifest");
    args.extend([
        "--manifest".into(), input(run.manifest)?,
        "--targets".into(), TARGETS.into(),
        "--rank".into(), recipe.factors.rank.to_string().into(),
        "--alpha".into(), recipe.factors.alpha.to_string().into(),
        "--lr".into(), recipe.lr.to_string().into(),
        "--epochs".into(), recipe.epochs.to_string().into(),
        "--seed".into(), recipe.seed.to_string().into(),
        "--max-patches".into(), recipe.max_patches.to_string().into(),
        "--eval-rows".into(), run.eval_rows.to_string().into(),
        "--lambda-stop".into(), "1".into(),
        "--training-cfg-rate".into(), "0.1".into(),
    ]);
    if let Some(adapter) = adapter {
        ensure!(adapter.factors == recipe.factors, "LoRA recipe mismatch");
        args.extend(["--lora".into(), input(adapter.path)?]);
    }
    let (training, eval_rows) = if let Operation::Train { out, activation_checkpointing, .. } = operation {
        ensure!(run.eval_rows < run.kept_rows, "no rows left for training");
        let rows = run.kept_rows - run.eval_rows;
        // voxr consumes three consecutive seeds per row.
        let draws = (rows as u64).checked_mul(u64::from(recipe.epochs))
            .and_then(|steps| steps.checked_mul(3)).context("training counter overflow")?;
        recipe.seed.checked_add(draws - 1).context("training seed overflow")?;
        args.extend(["--out".into(), out.as_os_str().to_owned()]);
        if activation_checkpointing {
            args.push("--checkpoint".into());
        }
        let primary = if run.eval_rows == 0 { Primary::LastEpoch } else { Primary::LowestEvalTotal };
        (Some(Training { out: out.into(), primary, epochs, rows }), run.eval_rows)
    } else {
        args.push("--eval-only".into());
        let rows = if run.eval_rows == 0 { run.kept_rows } else { run.eval_rows.min(run.kept_rows) };
        (None, rows)
    };
    // eval_common draws a timestep and noise per held-out row from a separate fixed seed.
    ensure!((eval_rows as u64) <= (u64::MAX - EVAL_SEED + 1) / 2, "eval seed overflow");
    let eval = (eval_rows > 0).then_some(EvalSpec { rows: eval_rows, max_patches: recipe.max_patches, device });
    Ok(Plan { tool: Tool::VoxcpmFinetune, args, training, eval })
}

#[derive(Clone, Copy)]
pub(crate) enum Stream {
    Stdout,
    Stderr,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Event {
    Diagnostic,
    RowProcessed {
        epoch: u32,
        epochs: u32,
        row_index: usize,
        rows: usize,
        diff: f64,
        stop: f64,
        total: f64,
    },
    Eval(EvalMetric),
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Mode {
    Train,
    EvalOnly,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Record {
    Eval,
}

#[derive(Debug, PartialEq, Deserialize)]
pub(crate) struct EvalMetric {
    record: Record,
    pub(crate) mode: Mode,
    // A missing field is not the explicit null emitted by --eval-only.
    #[serde(deserialize_with = "Option::deserialize")]
    pub(crate) epoch: Option<u32>,
    pub(crate) eval_rows: usize,
    pub(crate) eval_seed: u64,
    pub(crate) max_patches: u32,
    pub(crate) device: Device,
    pub(crate) weights_dense: bool,
    pub(crate) lambda_diff: f64,
    pub(crate) lambda_stop: f64,
    pub(crate) eval_diff: f64,
    pub(crate) eval_stop: f64,
    pub(crate) eval_total: f64,
}

fn fraction<T: std::str::FromStr>(value: &str) -> Result<(T, T)> {
    let (index, count) = value.split_once('/').context("missing counter separator")?;
    let parse = |part: &str| {
        ensure!(part.bytes().all(|b| b.is_ascii_digit()), "invalid counter");
        part.parse().ok().context("invalid counter")
    };
    Ok((parse(index)?, parse(count)?))
}

fn loss(value: &str) -> Result<f64> {
    let loss = value.parse::<f64>().context("invalid training loss")?;
    ensure!(loss.is_finite() && loss >= 0.0, "invalid training loss");
    Ok(loss)
}

impl Plan {
    pub(crate) fn parse_line(&self, stream: Stream, line: &str) -> Result<Event> {
        if self.tool != Tool::VoxcpmFinetune {
            return Ok(Event::Diagnostic);
        }
        let line = line.trim();
        match stream {
            Stream::Stdout if line.starts_with('{') => {
                let expected = self.eval.as_ref().context("unexpected eval metric")?;
                // Deserializer errors may quote private fields from the CLI.
                let metric: EvalMetric = serde_json::from_str(line)
                    .map_err(|_| anyhow::anyhow!("invalid eval record"))?;
                match (&self.training, &metric.mode, metric.epoch) {
                    (Some(run), Mode::Train, Some(epoch)) if (1..=run.epochs).contains(&epoch) => {}
                    (None, Mode::EvalOnly, None) => {}
                    _ => bail!("invalid eval mode or epoch"),
                }
                ensure!(
                    metric.eval_rows == expected.rows && metric.max_patches == expected.max_patches
                        && metric.device == expected.device && metric.eval_seed == EVAL_SEED
                        && !metric.weights_dense && metric.lambda_diff == 1.0 && metric.lambda_stop == 1.0,
                    "eval parameters differ from plan"
                );
                ensure!(
                    [metric.eval_diff, metric.eval_stop, metric.eval_total].iter()
                        .all(|v| v.is_finite() && *v >= 0.0),
                    "invalid eval loss"
                );
                Ok(Event::Eval(metric))
            }
            Stream::Stderr if line.starts_with("epoch ") => {
                let fields: Vec<_> = line.split_whitespace().collect();
                if fields.get(2) != Some(&"row") {
                    return Ok(Event::Diagnostic);
                }
                let ["epoch", epoch, "row", row, "loss/diff", diff, "loss/stop", stop, "total", total] = fields.as_slice() else {
                    bail!("invalid training row");
                };
                let run = self.training.as_ref().context("unexpected training row")?;
                let (epoch, epochs) = fraction::<u32>(epoch)?;
                let (row_index, rows) = fraction::<usize>(row.strip_suffix(':').context("missing row colon")?)?;
                ensure!(epochs == run.epochs && (1..=epochs).contains(&epoch), "invalid training epoch");
                ensure!(rows == run.rows && row_index < rows, "invalid training row index");
                Ok(Event::RowProcessed {
                    epoch,
                    epochs,
                    row_index,
                    rows,
                    diff: loss(diff)?,
                    stop: loss(stop)?,
                    total: loss(total)?,
                })
            }
            _ => Ok(Event::Diagnostic),
        }
    }
}

#[cfg(test)]
mod tests;
