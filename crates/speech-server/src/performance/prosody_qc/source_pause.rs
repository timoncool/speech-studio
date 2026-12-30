use super::super::{features::{admit_native_pcm, Missing}, types::AudioSlice};

pub(crate) struct QuietMasks<'a> {
    pcm: &'a [f32],
    offset: u32,
    peak: f64,
    hops: Vec<([u32; 2], f64)>,
}

fn rms(samples: &[f32]) -> f64 {
    (samples.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
}

impl<'a> QuietMasks<'a> {
    pub(crate) fn new(audio: &AudioSlice, pcm: &'a [f32]) -> Result<Self, Missing> {
        let rate = audio.sample_rate as usize;
        if !(8000..=96000).contains(&rate) || audio.from >= audio.to
            || pcm.len() != (audio.to - audio.from) as usize
        {
            return Err(Missing::Boundary);
        }
        if pcm.len() > 24 * rate {
            return Err(Missing::TooLong);
        }
        admit_native_pcm(pcm)?;
        let mut hops = Vec::new();
        let mut peak = 0.0_f64;
        for i in 0..(pcm.len() * 100).div_ceil(rate) {
            let from = i * rate / 100;
            let to = ((i + 1) * rate / 100).min(pcm.len());
            let level = rms(&pcm[from..to]);
            peak = peak.max(level);
            hops.push(([audio.from + from as u32, audio.from + to as u32], level));
        }
        if peak <= 1e-6 {
            return Err(Missing::Silence);
        }
        Ok(Self { pcm, offset: audio.from, peak, hops })
    }

    pub(crate) fn core(&self, left: [u32; 2], right: [u32; 2]) -> Result<[u32; 2], Missing> {
        let end = self.offset + self.pcm.len() as u32;
        if left[0] < self.offset || left[0] >= left[1] || left[1] >= right[0]
            || right[0] >= right[1] || right[1] > end
        {
            return Err(Missing::Boundary);
        }
        let mut common = [left[1], right[0]];
        // Bracket the QC speech threshold (-35 dB) on the same native 10 ms grid.
        for db in [-30.0, -35.0, -40.0] {
            let threshold = self.peak * 10f64.powf(db / 20.0);
            let mut active = [false; 2];
            let mut run: Option<[u32; 2]> = None;
            for &([a, b], level) in &self.hops {
                if b <= left[0] || a >= right[1] {
                    continue;
                }
                for (i, [start, end]) in [left, right].into_iter().enumerate() {
                    let (x, y) = (a.max(start), b.min(end));
                    if x < y {
                        let part = &self.pcm[(x - self.offset) as usize..(y - self.offset) as usize];
                        let power = rms(part);
                        active[i] |= power >= threshold && power > 1e-6;
                    }
                }
                let (start, end) = (a.max(left[1]), b.min(right[0]));
                if start < end && level < threshold {
                    let bounds = run.get_or_insert([start, start]);
                    if bounds[1] != start {
                        return Err(Missing::Unverified);
                    }
                    bounds[1] = end;
                }
            }
            if !active.into_iter().all(|value| value) {
                return Err(Missing::Unverified);
            }
            let [a, b] = run.ok_or(Missing::Insufficient)?;
            common = [common[0].max(a), common[1].min(b)];
        }
        (common[0] < common[1]).then_some(common).ok_or(Missing::Unverified)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::performance::types::digest;

    fn audio(len: usize) -> AudioSlice {
        AudioSlice {
            hash: digest("synthetic"), format: "pcm_s16le_mono".into(),
            from: 37, to: 37 + len as u32, sample_rate: 16000,
        }
    }

    #[test]
    fn only_one_common_run_between_active_words() {
        let mut pcm = vec![0.4; 1600];
        let core = |pcm: &[f32]| {
            QuietMasks::new(&audio(pcm.len()), pcm)?.core([37, 357], [1317, 1637])
        };
        assert_eq!(core(&pcm), Err(Missing::Insufficient));
        pcm[320..1280].fill(0.0);
        pcm[320..480].fill(0.006);
        assert_eq!(core(&pcm), Ok([517, 1317]));
        pcm[800..960].fill(0.006);
        assert_eq!(core(&pcm), Err(Missing::Unverified));
        pcm[800..960].fill(0.4);
        assert_eq!(core(&pcm), Err(Missing::Unverified));
        pcm[320..1280].fill(0.006);
        assert_eq!(core(&pcm), Err(Missing::Insufficient));
        pcm[..1280].fill(0.0);
        assert_eq!(core(&pcm), Err(Missing::Unverified));
    }

    #[test]
    fn exact_limit_clipping_and_foreign_slice() {
        let mut pcm = vec![0.4; 24 * 16000];
        pcm[320..1280].fill(0.0);
        let cut = audio(pcm.len());
        let masks = QuietMasks::new(&cut, &pcm).unwrap();
        assert_eq!(masks.core([37, 357], [1317, 1637]), Ok([357, 1317]));
        pcm.push(0.4);
        assert!(matches!(QuietMasks::new(&cut, &pcm), Err(Missing::Boundary)));
        assert!(matches!(QuietMasks::new(&audio(pcm.len()), &pcm), Err(Missing::TooLong)));
        pcm.pop();
        pcm[100] = -1.0;
        assert!(matches!(QuietMasks::new(&cut, &pcm), Err(Missing::Clipped)));
    }

    #[test]
    fn rejects_word_bounds_outside_the_native_slice() {
        let mut pcm = vec![0.4; 1600];
        pcm[320..1280].fill(0.0);
        let cut = audio(pcm.len());
        let masks = QuietMasks::new(&cut, &pcm).unwrap();
        for (left, right) in [
            ([36, 357], [1317, 1637]),
            ([37, 357], [1317, 1638]),
            ([37, 37], [1317, 1637]),
            ([37, 357], [1317, 1317]),
            ([37, 1317], [1317, 1637]),
        ] {
            assert_eq!(masks.core(left, right), Err(Missing::Boundary));
        }
        assert_eq!(masks.core([37, 357], [1317, 1637]), Ok([357, 1317]));
    }
}
