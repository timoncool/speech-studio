use crate::audio::{media::acting_process as codec, wavio::{take_audio, TakeAudio}};
use crate::performance::{capture::Draft, features::{admit_native_pcm, Interval}, types::{PerformanceSample, Purpose}};
use crate::speech::{self, acting_api::capture::Access, storage};
use crate::AppState;
use axum::http::HeaderMap;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) struct Native {
    pub pcm: Vec<f32>,
    pub rate: u32,
    pub cut: Interval,
}

type Check<'a> = &'a dyn Fn() -> Result<(), String>;

fn validate(rate: u32, [from, to]: Interval) -> Result<(), String> {
    if !(8000..=96000).contains(&rate) || from >= to || to - from > 120 * rate as usize {
        return Err("invalid native interval".into());
    }
    Ok(())
}

fn admit(samples: &[f32]) -> Result<(), String> {
    admit_native_pcm(samples).map_err(|reason| format!("native PCM: {reason:?}"))
}

fn confirmed(pcm: &[f32], rate: u32, cut: Interval, check: Check) -> Result<Native, String> {
    validate(rate, cut)?;
    // Draft::confirm lends only the selected frames; the offset is for native_interval.
    if pcm.len() != cut[1] - cut[0] {
        return Err("incomplete capture".into());
    }
    let mut output = Vec::with_capacity(pcm.len());
    for chunk in pcm.chunks(8192) {
        check()?;
        admit(chunk)?;
        output.extend_from_slice(chunk);
    }
    Ok(Native { pcm: output, rate, cut })
}

fn regular(path: &Path) -> Result<(), String> {
    if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Err("missing or linked audio".into());
    }
    Ok(())
}

fn fingerprint(path: &Path, check: Check) -> Result<blake3::Hash, String> {
    regular(path)?;
    codec::content_digest(path, || check().map_err(codec::FlacError::Cancelled))
        .map_err(|error| match error {
            codec::FlacError::Cancelled(reason) => reason,
            _ => "audio read failed".into(),
        })
}

pub(crate) struct Reader<'a> {
    pub state: &'a AppState,
    pub headers: &'a HeaderMap,
    pub access: &'a Access,
    pub cancelled: &'a dyn Fn() -> bool,
}

impl Reader<'_> {
    fn check(&self) -> Result<(), String> {
        if (self.cancelled)() { return Err("cancelled".into()); }
        crate::jobs::check_cancelled()?;
        self.access.verify(self.state, self.headers)
    }

    fn target(&self, sample: &PerformanceSample) -> Result<(), String> {
        self.check()?;
        self.access.check_target(self.state, self.headers, sample.purpose, sample.reading.as_ref())
            .map_err(|_| "sample target changed".into())
    }

    pub fn temporary(&self, draft: &mut Draft, sample: &PerformanceSample) -> Result<Native, String> {
        self.target(sample)?;
        let cut = [sample.audio.from as usize, sample.audio.to as usize];
        validate(sample.audio.sample_rate, cut)?;
        let mut result = None;
        draft.confirm(self.state, self.headers, draft.id(), sample, |pcm, rate, _| {
            result = Some(confirmed(pcm, rate, cut, &|| self.check())?);
            Ok(())
        })?;
        self.target(sample)?;
        result.ok_or_else(|| "missing capture".into())
    }

    fn private_path(&self, sample: &PerformanceSample) -> Result<PathBuf, String> {
        self.target(sample)?;
        let (pid, block) = self.access.target();
        let book = speech::load(&self.state.workspace, pid).map_err(|_| "book unavailable")?;
        let doc = book.performance.as_ref().ok_or("missing performance")?;
        if !sample.consent || !doc.samples.iter().flatten().any(|s| s == sample) {
            return Err("sample unavailable".into());
        }
        storage::check_sample_metadata(sample)?;
        sample.check().map_err(|_| "invalid sample")?;
        if sample.purpose == Purpose::Line && !doc.bindings.iter().flatten().any(|binding|
            binding.block_id == block && binding.sample.as_ref().is_some_and(|s|
                s.id == sample.id && s.purpose == sample.purpose)
                && binding.reading.as_ref().is_some_and(|r| r.approved && Some(&r.selected) == sample.reading.as_ref()))
        {
            return Err("sample binding changed".into());
        }
        let dir = self.state.workspace.join(pid);
        let op = storage::operation_id(&dir, sample)?;
        if dir.join(format!(".remove-{op}")).try_exists().map_err(|_| "cleanup unavailable")? {
            return Err("sample removed".into());
        }
        Ok(dir.join(format!("performance-{op}.wav")))
    }

    pub fn private(&self, sample: &PerformanceSample) -> Result<Native, String> {
        let path = self.private_path(sample)?;
        let rate = sample.audio.sample_rate;
        let cut = [sample.audio.from as usize, sample.audio.to as usize];
        validate(rate, cut)?;
        let check = || self.check();
        let before = fingerprint(&path, &check)?;
        let file = File::open(&path).map_err(|_| "sample unavailable")?;
        let selected = storage::verify_sample_pcm(sample, BufReader::new(file), check, true)?;
        let mut pcm = Vec::with_capacity(selected.len());
        for chunk in selected.chunks(8192) {
            check()?;
            let start = pcm.len();
            pcm.extend(chunk.iter().map(|&v| v as f32 / 32768.0));
            admit(&pcm[start..])?;
        }
        if pcm.len() != cut[1] - cut[0] || before != fingerprint(&path, &check)?
            || path != self.private_path(sample)?
        {
            return Err("sample changed".into());
        }
        self.target(sample)?;
        Ok(Native { pcm, rate, cut })
    }

    fn take_path(&self, number: u32) -> Result<PathBuf, String> {
        self.check()?;
        self.access.check_block(self.state, self.headers, None)?;
        let (pid, block) = self.access.target();
        let book = speech::load(&self.state.workspace, pid).map_err(|_| "book unavailable")?;
        let mut matches = book.blocks().filter(|b| b.id == block)
            .flat_map(|b| &b.takes).filter(|take| take.n == number);
        let take = matches.next().ok_or("missing take")?;
        if matches.next().is_some() || !speech::project::recording_file(&take.file) {
            return Err("invalid take".into());
        }
        let dir = speech::jobs::takes_dir(&speech::api::paths(self.state), pid);
        if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            return Err("invalid takes directory".into());
        }
        Ok(dir.join(&take.file))
    }

    pub fn take(&self, number: u32, cut: Interval) -> Result<Native, String> {
        self.take_with(number, cut, codec::decode_flac)
    }

    fn take_with(&self, number: u32, cut: Interval, decode: impl FnOnce(
        &Path, &Path, Instant, Check, Arc<tempfile::TempDir>,
    ) -> Result<(), codec::FlacError>) -> Result<Native, String> {
        let path = self.take_path(number)?;
        regular(&path)?;
        let work = Arc::new(tempfile::tempdir().map_err(|_| "temporary storage unavailable")?);
        let source = work.path().join("source");
        let check = || self.check();
        // Decode a private snapshot, not a pathname that can be swapped back during decoding.
        let mut input = File::open(&path).map_err(|_| "take unavailable")?;
        let mut output = File::create(&source).map_err(|_| "cannot stage take")?;
        let mut hash = blake3::Hasher::new();
        let mut buffer = [0; 65536];
        loop {
            check()?;
            let n = input.read(&mut buffer).map_err(|_| "take read failed")?;
            if n == 0 { break; }
            hash.update(&buffer[..n]);
            output.write_all(&buffer[..n]).map_err(|_| "take staging failed")?;
        }
        drop(output);
        let native = match take_audio(&source).map_err(|_| "invalid take header")? {
            TakeAudio::Wav(_) => read_wav(&source, cut, None, &check)?,
            TakeAudio::Flac(channels) => {
                let (rate, _, _, frames) = codec::streaminfo(&source).map_err(|_| "invalid FLAC")?;
                validate(rate, cut)?;
                if cut[1] as u64 > frames { return Err("incomplete FLAC".into()); }
                let wav = work.path().join("native.wav");
                decode(&source, &wav, Instant::now() + Duration::from_secs(60), &check, work.clone())
                    .map_err(|error| match error {
                        codec::FlacError::Cancelled(reason) => reason,
                        codec::FlacError::Timeout => "take decode timeout".into(),
                        _ => "take decode failed".into(),
                    })?;
                read_wav(&wav, cut, Some((rate, channels, frames)), &check)?
            }
            TakeAudio::Unknown => return Err("unsupported take".into()),
        };
        if self.take_path(number)? != path || fingerprint(&path, &check)? != hash.finalize() {
            return Err("take changed".into());
        }
        self.access.check_block(self.state, self.headers, None)?;
        check()?;
        Ok(native)
    }
}

fn read_wav(
    path: &Path, cut: Interval, expected: Option<(u32, u16, u64)>, check: Check,
) -> Result<Native, String> {
    check()?;
    let mut reader = hound::WavReader::open(path).map_err(|_| "invalid native WAV")?;
    let spec = reader.spec();
    let rate = spec.sample_rate;
    let frames = reader.duration() as usize;
    validate(rate, cut)?;
    if cut[1] > frames || spec.channels == 0 || !(1..=32).contains(&spec.bits_per_sample)
        || expected.is_some_and(|info| info != (rate, spec.channels, frames as u64))
    {
        return Err("native format or length mismatch".into());
    }
    let channels = spec.channels as usize;
    let scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
    let mut samples: Box<dyn Iterator<Item = Result<f32, hound::Error>> + '_> = match spec.sample_format {
        hound::SampleFormat::Float => Box::new(reader.samples::<f32>()),
        hound::SampleFormat::Int => Box::new(reader.samples::<i32>().map(move |s| s.map(|v| v as f32 / scale))),
    };
    let mut pcm = Vec::with_capacity(cut[1] - cut[0]);
    let mut frame = vec![0.0; channels];
    for index in 0..frames {
        if index % 4096 == 0 { check()?; }
        for value in &mut frame {
            *value = samples.next().ok_or("incomplete frame")?.map_err(|_| "invalid PCM")?;
        }
        if (cut[0]..cut[1]).contains(&index) {
            admit(&frame)?;
            pcm.push(frame.iter().sum::<f32>() / channels as f32);
        }
    }
    check()?;
    Ok(Native { pcm, rate, cut })
}

#[cfg(test)]
#[path = "raw_take_tests.rs"]
mod tests;
