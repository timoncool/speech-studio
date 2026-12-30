use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use hound::WavReader;

pub(crate) struct MonoReader {
    reader: WavReader<BufReader<File>>,
    #[cfg(test)]
    pub(crate) frames_read: usize,
    #[cfg(test)]
    pub(crate) largest_read: usize,
}

impl MonoReader {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let reader = WavReader::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let spec = reader.spec();
        if spec.sample_rate == 0 || reader.duration() == 0 || !(1..=32).contains(&spec.bits_per_sample) {
            return Err(format!("invalid or empty WAV: {}", path.display()));
        }
        Ok(Self {
            reader,
            #[cfg(test)]
            frames_read: 0,
            #[cfg(test)]
            largest_read: 0,
        })
    }

    pub(crate) fn rate(&self) -> u32 {
        self.reader.spec().sample_rate
    }

    pub(crate) fn frames(&self) -> usize {
        self.reader.duration() as usize
    }

    pub(crate) fn read(&mut self, start: usize, end: usize) -> Result<Vec<f32>, String> {
        if start > end || end > self.frames() {
            return Err(format!("invalid WAV range {start}..{end} for {} frames", self.frames()));
        }
        if start == end {
            return Ok(Vec::new());
        }
        self.reader.seek(start as u32).map_err(|e| format!("seek WAV frame {start}: {e}"))?;
        let samples = super::decode_mono(&mut self.reader, end - start)?;
        if samples.len() != end - start || samples.iter().any(|s| !s.is_finite()) {
            return Err(format!("invalid WAV data at frames {start}..{end}"));
        }
        #[cfg(test)]
        {
            self.frames_read += samples.len();
            self.largest_read = self.largest_read.max(samples.len());
        }
        Ok(samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::wavio::{encode_wav, read_mono_f32, write_mono_f32};

    #[test]
    fn repeated_and_backward_reads_use_frames_not_channels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        let stereo: Vec<_> = (0..200_000).map(|i| (i % 127) as f32 / 64.0 - 1.0).collect();
        std::fs::write(&path, encode_wav(&stereo, 44100, 2)).unwrap();
        let (expected, rate) = read_mono_f32(&path).unwrap();
        let mut reader = MonoReader::open(&path).unwrap();
        assert_eq!((reader.rate(), reader.frames()), (rate, 100_000));
        for (start, end) in [(99_990, 100_000), (0, 1), (76543, 76546), (76543, 76546), (100_000, 100_000)] {
            assert_eq!(reader.read(start, end).unwrap(), expected[start..end]);
        }
        assert_eq!(reader.frames_read, 17);
        assert!(reader.read(3, 2).is_err());
        assert!(reader.read(0, usize::MAX).is_err());
    }

    #[test]
    fn missing_empty_nonfinite_and_truncated_are_not_silence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mono.wav");
        assert!(MonoReader::open(&path).is_err());
        write_mono_f32(&path, &[], 16000).unwrap();
        assert!(MonoReader::open(&path).is_err());
        write_mono_f32(&path, &[0.25, f32::NAN], 16000).unwrap();
        assert!(MonoReader::open(&path).unwrap().read(0, 2).is_err());
        let mut bytes = encode_wav(&[0.0; 100], 16000, 1);
        bytes.pop();
        std::fs::write(&path, bytes).unwrap();
        assert!(MonoReader::open(&path).and_then(|mut r| r.read(90, 100)).is_err());
    }
}
