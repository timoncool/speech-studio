use super::SR;
use crate::audio::loudness::{self, Levelled};
use crate::jobs::{check_cancelled, limiter};
use std::borrow::Cow;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const PAGE: usize = 262_144;

pub(super) enum Mix {
    Memory(Vec<f32>),
    Disk(Disk),
}

impl Mix {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Memory(samples) => samples.len(),
            Self::Disk(file) => file.len(),
        }
    }

    pub(super) fn memory(&mut self) -> Result<&mut Vec<f32>, String> {
        match self {
            Self::Memory(samples) => Ok(samples),
            Self::Disk(_) => Err("track mixing requires a resident montage".into()),
        }
    }

    pub(super) fn part(&mut self, start: usize, end: usize) -> Result<Cow<'_, [f32]>, String> {
        match self {
            Self::Memory(samples) => Ok(Cow::Borrowed(&samples[start..end])),
            Self::Disk(file) => file.read(start, end).map(Cow::Owned),
        }
    }

    pub(super) fn extend_to(&mut self, end: usize) -> Result<(), String> {
        if end > self.len() {
            match self {
                Self::Memory(samples) => samples.resize(end, 0.0),
                Self::Disk(file) => {
                    file.pcm.set_len(offset(end)?).map_err(io_error)?;
                    file.frames = end;
                }
            }
        }
        Ok(())
    }

    pub(super) fn edit(&mut self, start: usize, len: usize, apply: impl FnOnce(&mut [f32])) -> Result<(), String> {
        match self {
            Self::Memory(samples) => apply(&mut samples[start..start + len]),
            Self::Disk(file) => {
                let mut samples = file.read(start, start + len)?;
                apply(&mut samples);
                file.write(start, &samples)?;
            }
        }
        Ok(())
    }

    pub(super) fn add(&mut self, start: usize, samples: &[f32]) -> Result<(), String> {
        if samples.is_empty() {
            return self.extend_to(start);
        }
        if let Self::Disk(file) = self {
            if start >= file.len() {
                // A seek past EOF supplies the pause without materializing it.
                return file.write_samples(start, samples, |s| 0.0 + s);
            }
        }
        self.extend_to(start + samples.len())?;
        self.edit(start, samples.len(), |dst| {
            for (out, sample) in dst.iter_mut().zip(samples) {
                *out += *sample;
            }
        })
    }

    pub(super) fn level(&mut self, target: f64, peak: f64) -> Result<Levelled, String> {
        match self {
            Self::Memory(samples) => loudness::level(samples, SR, target, peak, true),
            Self::Disk(file) => file.level(target, peak),
        }
    }

    pub(super) fn room_tone(&mut self) -> Result<(), String> {
        match self {
            Self::Memory(samples) => crate::speech::acx::room_tone(samples, SR, 0.0, 0.0),
            Self::Disk(file) => file.transform(crate::speech::acx::fill_silence())?,
        }
        Ok(())
    }
}

pub(super) struct Disk {
    pcm: std::fs::File,
    frames: usize,
}

fn offset(frame: usize) -> Result<u64, String> {
    (frame as u64).checked_mul(4).ok_or_else(|| "export PCM offset overflow".into())
}

fn io_error(error: std::io::Error) -> String {
    format!("export PCM: {error}")
}

impl Disk {
    pub(super) fn new(work: &Path) -> Result<Self, String> {
        Ok(Self { pcm: tempfile::tempfile_in(work).map_err(io_error)?, frames: 0 })
    }

    pub(super) fn len(&self) -> usize {
        self.frames
    }

    pub(super) fn read(&mut self, start: usize, end: usize) -> Result<Vec<f32>, String> {
        self.pcm.seek(SeekFrom::Start(offset(start)?)).map_err(io_error)?;
        let mut samples = Vec::with_capacity(end - start);
        let mut buf = vec![0; (end - start).min(PAGE) * 4];
        while samples.len() < end - start {
            check_cancelled()?;
            let count = (end - start - samples.len()).min(PAGE) * 4;
            self.pcm.read_exact(&mut buf[..count]).map_err(io_error)?;
            samples.extend(buf[..count].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        }
        Ok(samples)
    }

    pub(super) fn write(&mut self, start: usize, samples: &[f32]) -> Result<(), String> {
        self.write_samples(start, samples, |s| s)
    }

    fn write_samples(&mut self, start: usize, samples: &[f32], map: impl Fn(f32) -> f32) -> Result<(), String> {
        self.pcm.seek(SeekFrom::Start(offset(start)?)).map_err(io_error)?;
        let mut buf = Vec::with_capacity(samples.len().min(PAGE) * 4);
        for chunk in samples.chunks(PAGE) {
            check_cancelled()?;
            buf.clear();
            for s in chunk {
                buf.extend_from_slice(&map(*s).to_le_bytes());
            }
            self.pcm.write_all(&buf).map_err(io_error)?;
        }
        self.frames = self.frames.max(start + samples.len());
        Ok(())
    }

    fn transform(&mut self, mut apply: impl FnMut(&mut f32)) -> Result<(), String> {
        for start in (0..self.frames).step_by(PAGE) {
            let mut samples = self.read(start, self.frames.min(start + PAGE))?;
            samples.iter_mut().for_each(&mut apply);
            self.write(start, &samples)?;
        }
        Ok(())
    }

    fn measure(&mut self) -> Result<f64, String> {
        let mut meter = loudness::ProgrammeMeter::new(SR).ok_or_else(|| t!("media-loudnorm-silent"))?;
        for start in (0..self.frames).step_by(PAGE) {
            meter.feed(&self.read(start, self.frames.min(start + PAGE))?);
        }
        meter.finish().filter(|v| v.is_finite()).map(|v| v + loudness::DUAL_MONO_DB)
            .ok_or_else(|| t!("media-loudnorm-silent"))
    }

    fn true_peak(&mut self) -> Result<f64, String> {
        // mono_pieces uses 1024-frame FFT overlap-add. Keep the FFT grid and
        // discard the artificial endpoint transients on both sides of each page.
        let factor = (192_000 / SR).max(4);
        let mut peak = 0.0f32;
        for start in (0..self.frames).step_by(PAGE) {
            let end = self.frames.min(start + PAGE);
            let left = start.saturating_sub(2048);
            let samples = self.read(left, self.frames.min(end + 2048))?;
            let from = (start - left) * factor as usize;
            let to = (end - left) * factor as usize;
            let mut sent = 0;
            audio_post::resample::mono_pieces(&samples, SR, SR * factor, |piece| {
                let a = from.saturating_sub(sent);
                let z = to.saturating_sub(sent).min(piece.len());
                if a < z {
                    peak = piece[a..z].iter().fold(peak, |m, v| m.max(v.abs()));
                }
                sent += piece.len();
                Ok(())
            }).map_err(|e| format!("true peak resampling: {e:#}"))?;
        }
        Ok(if peak <= 0.0 { -120.0 } else { 20.0 * (peak as f64).log10() })
    }

    fn limit(&mut self, threshold: f64) -> Result<(), String> {
        let segment = (limiter::SEGMENT_SECS * SR as f64) as usize;
        let mut start = 0;
        while start < self.frames {
            let end = self.frames.min(start + 2 * segment);
            let mut window = self.read(start, end)?;
            if window.len() > segment {
                if let Some(cut) = limiter::quiet_cut(&window[segment..], SR, threshold, end == self.frames) {
                    window.truncate(segment + cut);
                }
            }
            limiter::limit_mono(&mut window, SR, threshold, &limiter::SPEECH);
            self.write(start, &window)?;
            start += window.len();
        }
        Ok(())
    }

    fn level(&mut self, target: f64, peak: f64) -> Result<Levelled, String> {
        if self.frames <= PAGE {
            let mut samples = self.read(0, self.frames)?;
            let done = loudness::level(&mut samples, SR, target, peak, true)?;
            self.write(0, &samples)?;
            return Ok(done);
        }
        let before = self.measure()?;
        let mut now = before;
        let mut limit_db = peak - loudness::TRUE_PEAK_MARGIN_DB;
        let mut over = 0.0;
        for _ in 0..8 {
            let gain = 10f32.powf(((target - now) / 20.0) as f32);
            let threshold = 10f64.powf(limit_db / 20.0);
            let mut needs_limit = false;
            self.transform(|s| {
                *s *= gain;
                needs_limit |= s.abs() as f64 > threshold;
            })?;
            if needs_limit {
                self.limit(threshold)?;
            }
            now = self.measure()?;
            over = self.true_peak()? - peak;
            if over > 0.0 {
                limit_db -= over + 0.05;
            } else if (now - target).abs() < 0.5 {
                break;
            }
        }
        if over > 0.0 {
            let gain = 10f32.powf((-(over + 0.05) / 20.0) as f32);
            self.transform(|s| *s *= gain)?;
            now = self.measure()?;
        }
        Ok(Levelled { before, after: now })
    }
}
