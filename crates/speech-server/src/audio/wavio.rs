//! Мини WAV I/O для сборки таймлайна дубляжа (assemble.timeline): чтение WAV в mono f32 + запись
//! mono f32. hound читает PCM16 и float WAV, стерео сводим в mono усреднением.

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use std::path::Path;

mod mono_reader;
pub(crate) use mono_reader::MonoReader;

#[derive(Debug, PartialEq)]
pub(crate) enum TakeAudio {
    Wav(u16),
    Flac(u16),
    Unknown,
}

pub(crate) fn take_audio(path: &Path) -> Result<TakeAudio, String> {
    use std::io::{Read, Seek};

    let mut file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic).map_err(|e| format!("read {}: {e}", path.display()))?;
    match &magic {
        b"RIFF" => {
            file.rewind().map_err(|e| format!("rewind {}: {e}", path.display()))?;
            let reader = WavReader::new(file).map_err(|e| format!("open {}: {e}", path.display()))?;
            if reader.spec().sample_rate == 0 || reader.len() == 0 {
                return Err(format!("invalid WAV: {}", path.display()));
            }
            Ok(TakeAudio::Wav(reader.spec().channels))
        }
        b"fLaC" => {
            // STREAMINFO must be the first block. Its packed rate, channel count and bit depth start at byte 10.
            let mut header = [0; 4];
            let mut info = [0; 34];
            file.read_exact(&mut header).and_then(|_| file.read_exact(&mut info))
                .map_err(|e| format!("FLAC STREAMINFO {}: {e}", path.display()))?;
            let min_block = u16::from_be_bytes([info[0], info[1]]);
            let max_block = u16::from_be_bytes([info[2], info[3]]);
            let packed = u32::from_be_bytes([info[10], info[11], info[12], info[13]]);
            let rate = packed >> 12;
            let bits = ((packed >> 4) & 31) + 1;
            let bad_frames = info[7..10] != [0; 3] && info[4..7] > info[7..10];
            if header[0] & 0x7f != 0 || header[1..] != [0, 0, 34] || min_block < 16 || max_block < min_block || bad_frames || rate == 0 || bits < 4 {
                return Err(format!("invalid FLAC STREAMINFO: {}", path.display()));
            }
            Ok(TakeAudio::Flac(((packed >> 9) & 7) as u16 + 1))
        }
        _ => Ok(TakeAudio::Unknown),
    }
}

pub(crate) fn write_dual_mono_f32(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    if samples.is_empty() {
        return Err("empty take".into());
    }
    let spec = WavSpec { channels: 2, sample_rate, bits_per_sample: 32, sample_format: SampleFormat::Float };
    let mut writer = WavWriter::create(path, spec).map_err(|e| format!("create {}: {e}", path.display()))?;
    for sample in samples.iter().flat_map(|&sample| [sample, sample]) {
        writer.write_sample(sample).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    writer.finalize().map_err(|e| format!("finalize {}: {e}", path.display()))
}

/// Прочитать WAV -> (mono f32 сэмплы, sample_rate).
pub fn read_mono_f32(path: &Path) -> Result<(Vec<f32>, u32), String> {
    read_mono_f32_head(path, usize::MAX)
}

/// Первые `frames` кадров WAV -> (mono f32 сэмплы, sample_rate); остальное не читается.
pub fn read_mono_f32_head(path: &Path, frames: usize) -> Result<(Vec<f32>, u32), String> {
    let mut r = WavReader::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    Ok((decode_mono(&mut r, frames)?, r.spec().sample_rate))
}

fn decode_mono(r: &mut WavReader<impl std::io::Read>, frames: usize) -> Result<Vec<f32>, String> {
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let take = frames.saturating_mul(ch);
    let interleaved: Vec<f32> = match spec.sample_format {
        SampleFormat::Float => r
            .samples::<f32>()
            .take(take)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("read f32: {e}"))?,
        SampleFormat::Int => {
            let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .take(take)
                .map(|s| s.map(|v| v as f32 / max))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("read int: {e}"))?
        }
    };
    let mono: Vec<f32> = if ch <= 1 {
        interleaved
    } else {
        interleaved
            .chunks(ch)
            .map(|fr| fr.iter().sum::<f32>() / ch as f32)
            .collect()
    };
    Ok(mono)
}

/// Записать mono f32 -> WAV IEEE-float32.
pub fn write_mono_f32(path: &Path, data: &[f32], sample_rate: u32) -> Result<(), String> {
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    let mut w = WavWriter::create(path, spec).map_err(|e| format!("create {}: {e}", path.display()))?;
    for &s in data {
        w.write_sample(s).map_err(|e| format!("write: {e}"))?;
    }
    w.finalize().map_err(|e| format!("finalize: {e}"))?;
    Ok(())
}


/// PCM f32 as a PCM16 WAV in memory (a basic PCM header, which every engine of the studio reads as a reference).
pub fn encode_wav(samples: &[f32], sample_rate: i32, channels: i32) -> Vec<u8> {
    let spec = WavSpec { channels: channels.max(1) as u16, sample_rate: sample_rate.max(1) as u32, bits_per_sample: 16, sample_format: SampleFormat::Int };
    let mut out = std::io::Cursor::new(Vec::with_capacity(44 + samples.len() * 2));
    {
        let mut w = WavWriter::new(&mut out, spec).expect("a WAV header into memory");
        for &x in samples {
            w.write_sample((x.clamp(-1.0, 1.0) * 32767.0) as i16).expect("a sample into memory");
        }
        w.finalize().expect("a WAV into memory");
    }
    out.into_inner()
}

/// Linear resampling to 16 kHz: enough for the speech detector and the language id, the recogniser gets the same.
pub fn to_16k(x: &[f32], sr: u32) -> Vec<f32> {
    if sr == 16_000 || x.is_empty() {
        return x.to_vec();
    }
    let n = (x.len() as f64 * 16_000.0 / sr as f64) as usize;
    (0..n)
        .map(|i| {
            let at = i as f64 * sr as f64 / 16_000.0;
            let k = at as usize;
            let f = (at - k as f64) as f32;
            let a = x.get(k).copied().unwrap_or(0.0);
            let b = x.get(k + 1).copied().unwrap_or(a);
            a + (b - a) * f
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_mono_keeps_each_sample_and_the_native_rate() {
        let dir = tempfile::tempdir().unwrap();
        let mono = dir.path().join("mono.wav");
        let stereo = dir.path().join("stereo.wav");
        let samples = [-1.0, -0.25, 0.0, 0.375, 1.0];
        write_mono_f32(&mono, &samples, 44_100).unwrap();
        assert_eq!(take_audio(&mono).unwrap(), TakeAudio::Wav(1));
        write_dual_mono_f32(&stereo, &samples, 44_100).unwrap();
        assert_eq!(take_audio(&stereo).unwrap(), TakeAudio::Wav(2));
        let mut reader = WavReader::open(stereo).unwrap();
        assert_eq!(reader.spec().sample_rate, 44_100);
        assert_eq!(reader.duration(), samples.len() as u32);
        let data = reader.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
        for (frame, sample) in data.chunks_exact(2).zip(samples) {
            assert_eq!(frame, [sample, sample]);
        }
    }

    #[test]
    fn flac_channels_require_a_complete_streaminfo_block() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.flac");
        let mut bytes = [0u8; 42];
        bytes[..8].copy_from_slice(b"fLaC\x80\x00\x00\x22");
        bytes[8..12].copy_from_slice(&[0x10, 0, 0x10, 0]);
        // 24 kHz, mono, 16 bits, 2400 samples.
        bytes[18..26].copy_from_slice(&((24_000u64 << 44) | (15 << 36) | 2400).to_be_bytes());
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(take_audio(&path).unwrap(), TakeAudio::Flac(1));
        bytes[20] |= 2;
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(take_audio(&path).unwrap(), TakeAudio::Flac(2));
        for (offset, damage) in [(4, &[1][..]), (7, &[33]), (8, &[0; 4]), (18, &[0; 4])] {
            let mut bad = bytes;
            bad[offset..offset + damage.len()].copy_from_slice(damage);
            std::fs::write(&path, bad).unwrap();
            assert!(take_audio(&path).is_err());
        }
        for bad in [&bytes[..41], b"RIFFbroken"] {
            std::fs::write(&path, bad).unwrap();
            assert!(take_audio(&path).is_err());
        }
    }
}
