use super::{Error, Result};
use crate::voices::voxcpm_train::{Device, Event, Factors, Operation, Plan, Stream};
use speech_sys::hw::cards;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    ProcessSample,
    DeviceSample,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    NotApplicable,
    NoSample,
    ProcessCounter,
    DeviceCounter(cards::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Peak {
    pub(crate) bytes: u64,
    pub(crate) scope: Scope,
}

pub(super) type Sample = std::result::Result<u64, Unavailable>;

#[derive(Debug)]
pub(crate) struct Measurements {
    pub(crate) backend: Device,
    pub(crate) elapsed: Duration,
    pub(crate) ram: std::result::Result<Peak, Unavailable>,
    pub(crate) vram: std::result::Result<Peak, Unavailable>,
}

impl Measurements {
    pub(super) fn new(backend: Device) -> Self {
        Self {
            backend,
            elapsed: Duration::ZERO,
            ram: Err(Unavailable::NoSample),
            vram: Err(if backend == Device::Cpu { Unavailable::NotApplicable } else { Unavailable::NoSample }),
        }
    }

    pub(super) fn observe(&mut self, ram: Sample, vram: Sample) {
        let update = |peak: &mut std::result::Result<Peak, Unavailable>, value: Sample, scope| {
            match (*peak, value) {
                (Ok(previous), Ok(bytes)) if bytes > previous.bytes => *peak = Ok(Peak { bytes, scope }),
                (Err(_), sample) => *peak = sample.map(|bytes| Peak { bytes, scope }),
                _ => (),
            }
        };
        update(&mut self.ram, ram, Scope::ProcessSample);
        if self.backend == Device::Cuda {
            update(&mut self.vram, vram, Scope::DeviceSample);
        }
    }
}

pub(super) fn ram(system: &mut sysinfo::System, pid: u32) -> Sample {
    use sysinfo::{Pid, ProcessesToUpdate};

    let pid = Pid::from_u32(pid);
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).map(|process| process.memory()).filter(|&bytes| bytes > 0)
        .ok_or(Unavailable::ProcessCounter)
}

pub(super) fn vram(card: Option<&cards::CardId>) -> Sample {
    let id = card.ok_or(Unavailable::NotApplicable)?;
    let inventory = cards::inventory().map_err(Unavailable::DeviceCounter)?;
    let mut matches = inventory.cards.iter().filter(|c| c.id.as_ref() == Some(id));
    let device = matches.next().ok_or(Unavailable::DeviceCounter(cards::Error::Missing))?;
    if !inventory.complete || matches.next().is_some() || device.ordinal != 0 {
        return Err(Unavailable::DeviceCounter(cards::Error::Ambiguous));
    }
    device.nvml_index.map_err(Unavailable::DeviceCounter)?;
    // free_bytes is present only with a paired NVML total from the same reading.
    device.total_bytes.zip(device.free_bytes)
        .and_then(|(total, free)| total.checked_sub(free))
        .ok_or(Unavailable::DeviceCounter(cards::Error::Memory))
}

const MAX_LINE: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct Lines {
    bytes: Vec<u8>,
    overflow: bool,
}

impl Lines {
    pub(super) fn push(&mut self, bytes: &[u8], mut line: impl FnMut(&str) -> Result<()>) -> Result<()> {
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            let data = part.strip_suffix(b"\n").unwrap_or(part);
            let keep = data.len().min(MAX_LINE - self.bytes.len());
            self.bytes.extend_from_slice(&data[..keep]);
            self.overflow |= keep != data.len();
            if part.ends_with(b"\n") {
                self.finish(&mut line)?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(&mut self, line: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        if self.overflow {
            // Never parse a truncated prefix or the tail of an oversized diagnostic as evidence.
            let prefix = self.bytes.trim_ascii_start();
            if prefix.starts_with(b"LoRA:") {
                return Err(Error::AdapterLoad);
            }
            if prefix.starts_with(b"epoch ") || prefix.starts_with(b"{") || prefix.is_empty() {
                return Err(Error::Metric);
            }
        } else if !self.bytes.is_empty() {
            let text = std::str::from_utf8(&self.bytes).map_err(|_| Error::InvalidUtf8)?;
            line(text.trim_end_matches('\r'))?;
        }
        self.bytes.clear();
        self.overflow = false;
        Ok(())
    }
}

fn confirmation(operation: Operation<'_>, line: &str) -> Result<bool> {
    let (expected, adapter) = match operation {
        Operation::Train { run, warm_start, .. } => (run.recipe.factors, warm_start),
        Operation::Eval { run, adapter } => (run.recipe.factors, adapter),
        Operation::Clone { adapter: Some(adapter), .. } => (adapter.factors, Some(adapter)),
        Operation::Clone { adapter: None, .. } => return Err(Error::AdapterLoad),
    };
    let (rank, rest) = line.strip_prefix(r#"LoRA: targets=["q_proj", "v_proj"] rank="#)
        .and_then(|s| s.split_once(" alpha=")).ok_or(Error::AdapterLoad)?;
    let (alpha, rest) = rest.split_once(" -> 120 projection(s) adapted").ok_or(Error::AdapterLoad)?;
    let actual = Factors {
        rank: rank.parse().map_err(|_| Error::AdapterLoad)?,
        alpha: alpha.parse().map_err(|_| Error::AdapterLoad)?,
    };
    if actual != expected {
        return Err(Error::AdapterLoad);
    }
    let Some(adapter) = adapter else {
        return if rest.is_empty() { Ok(false) } else { Err(Error::AdapterLoad) };
    };
    let rest = rest.strip_prefix(", 240 tensor(s) loaded").ok_or(Error::AdapterLoad)?;
    let valid = match operation {
        Operation::Clone { .. } => rest.is_empty(),
        Operation::Eval { .. } | Operation::Train { .. } => {
            let source = rest.strip_prefix(" from ").ok_or(Error::AdapterLoad)?;
            let path = if matches!(operation, Operation::Train { .. }) {
                source.strip_suffix(" (warm start, 120 adapter(s) unfrozen for training)").ok_or(Error::AdapterLoad)?
            } else {
                source
            };
            Some(path) == adapter.path.to_str()
        }
    };
    if !valid {
        return Err(Error::AdapterLoad);
    }
    Ok(true)
}

fn metric_error(line: &str) -> Error {
    let non_finite = line.split(|c: char| c.is_ascii_whitespace() || matches!(c, ':' | ',' | '}' | '"'))
        .any(|token| token.parse::<f64>().is_ok_and(|v| !v.is_finite()));
    if non_finite { Error::NonFiniteLoss } else { Error::Metric }
}

fn diagnostic(line: &str) -> Option<Error> {
    let text = line.to_ascii_lowercase();
    let contains = |keys: &[&str]| keys.iter().any(|key| text.contains(key));
    if contains(&["out of memory", "out_of_memory", "cudaerrormemoryallocation", "failed to allocate", "memory allocation of "])
        || text.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word == "oom")
    {
        Some(Error::OutOfMemory)
    } else if contains(&["cuda driver", "cuda_error", "cudaerror", "cublas_status", "cudnn_status"])
        && contains(&["error", "fail", "not found", "insufficient", "not initialized", "mismatch"])
    {
        Some(Error::Cuda)
    } else if contains(&["no such file", "not found", "cannot find", "os error 2)", "missing component", "missing dll"]) {
        Some(Error::Component)
    } else if contains(&["cuda", "cublas", "cudnn", "nvcuda"]) &&
        contains(&["error", "fail", "unavailable", "insufficient", "not available", "no device", "not supported"]) {
        Some(Error::Cuda)
    } else {
        None
    }
}

#[derive(Default)]
pub(super) struct Progress {
    epochs: u32,
    row: usize,
    evaluations: u32,
    loaded: Option<bool>,
    // Only a classified diagnostic survives; no raw text from either pipe.
    pub(super) failure: Option<Error>,
}

impl Progress {
    pub(super) fn accept(
        &mut self, plan: &Plan, operation: Operation<'_>, stream: Stream, line: &str,
        notify: &mut impl FnMut(Event) -> Result<()>,
    ) -> Result<()> {
        let event = plan.parse_line(stream, line).map_err(|_| metric_error(line))?;
        match &event {
            Event::Diagnostic => {
                let line = line.trim_start();
                if line.starts_with("LoRA:") {
                    if self.loaded.is_some() || !matches!(stream, Stream::Stderr) {
                        return Err(Error::AdapterLoad);
                    }
                    self.loaded = Some(confirmation(operation, line)?);
                } else if let Some(reason) = diagnostic(line) {
                    if self.failure != Some(Error::OutOfMemory) {
                        self.failure = Some(reason);
                    }
                }
                return Ok(());
            }
            Event::RowProcessed { epoch, row_index, rows, .. } => {
                if self.epochs.checked_add(1) != Some(*epoch) || self.row != *row_index {
                    return Err(Error::Metric);
                }
                self.row += 1;
                if self.row == *rows {
                    self.row = 0;
                    self.epochs = *epoch;
                }
            }
            Event::Eval(metric) => {
                // The pipes are ordered independently, not relative to each other.
                self.evaluations = self.evaluations.checked_add(1).ok_or(Error::Metric)?;
                if metric.epoch.unwrap_or(1) != self.evaluations {
                    return Err(Error::Metric);
                }
            }
        }
        notify(event)
    }

    pub(super) fn complete(&self, operation: Operation<'_>) -> Result<()> {
        let (epochs, evaluations, adapter) = match operation {
            Operation::Train { run, warm_start, .. } => (
                run.recipe.epochs, if run.eval_rows > 0 { run.recipe.epochs } else { 0 }, warm_start,
            ),
            Operation::Eval { adapter, .. } => (0, 1, adapter),
            Operation::Clone { adapter, .. } => (0, 0, adapter),
        };
        if adapter.is_some() != (self.loaded == Some(true)) {
            return Err(Error::AdapterLoad);
        }
        if self.epochs != epochs || self.row != 0 || self.evaluations != evaluations {
            return Err(Error::Incomplete);
        }
        Ok(())
    }
}
