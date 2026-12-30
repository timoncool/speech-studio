use super::super::{features::{admit_native_pcm, Missing}, types::AudioSlice};
use super::super::types::{LineLexicalUnit, LineReviewContext, LineReviewEvidence};
use std::collections::BTreeSet;

const UNVERIFIED: &str = "source_pause_unverified";

#[derive(serde::Serialize)]
pub(crate) struct SourcePause {
    pub(crate) after: u32,
    pub(crate) core: [u32; 2],
    pub(crate) rate: u32,
    pub(crate) neighbors: [[u32; 2]; 2],
    #[serde(skip)]
    class: &'static str,
}

pub(crate) fn neighbors_at(units: &[LineLexicalUnit], after: u32) -> Result<&[LineLexicalUnit], String> {
    units.windows(2).find(|pair| pair[0].source[1] == after && pair[1].source[0] >= after
        && pair[0].frames[1] < pair[1].frames[0]).ok_or_else(|| UNVERIFIED.into())
}

impl SourcePause {
    pub(crate) fn verified(
        evidence: &LineReviewEvidence, context: &LineReviewContext, after: u32,
        text: &str, permitted: &BTreeSet<u32>,
    ) -> Result<Self, String> {
        let receipt = evidence.revalidate(context).map_err(|_| "request_conflict")?;
        let index = receipt.anchors.iter().position(|a| a.after == after).ok_or(UNVERIFIED)?;
        let core = evidence.source_pause(index).ok_or(UNVERIFIED)?;
        let rate = context.audio.sample_rate;
        let frame = receipt.anchors[index].frame;
        let margin = rate.div_ceil(100);
        if super::super::types::digest(text) != context.selected.digest
            || rate == 0 || frame.saturating_sub(core[0]) < margin || core[1].saturating_sub(frame) < margin
            || !super::reading_boundary(text, after, permitted)
        {
            return Err(UNVERIFIED.into());
        }
        let pair = neighbors_at(&receipt.units, after)?;
        let duration = |unit: &LineLexicalUnit| u64::from(unit.frames[1] - unit.frames[0]);
        let sum = duration(&pair[0]) + duration(&pair[1]);
        let gap = u64::from(core[1] - core[0]);
        let class = if gap * 4 < sum { "short" } else if gap * 2 < sum { "medium" } else { "long" };
        Ok(Self { after, core, rate, neighbors: [pair[0].source, pair[1].source], class })
    }

    pub(crate) fn propose(
        &self, alignment: &super::super::alignment::Alignment<'_>, after: u32, allowed: &BTreeSet<u32>,
    ) -> Result<&'static str, String> {
        if !alignment.reading.approved || !super::reading_boundary(alignment.source, after, allowed) {
            return Err("line_mismatch".into());
        }
        let chars: Vec<_> = alignment.source.chars().collect();
        let at = after as usize;
        let left = chars[..at].iter().rposition(|c| !c.is_alphanumeric()).map_or(0, |i| i + 1);
        let right = at + chars[at..].iter().position(|c| c.is_alphanumeric()).ok_or("line_mismatch")?;
        let end = right + chars[right..].iter().take_while(|c| c.is_alphanumeric()).count();
        let project = |from: usize, to: usize| {
            let span = super::super::types::Focus {
                from: from as u32, to: to as u32, expected: chars[from..to].iter().collect(),
            };
            alignment.project(&span, &|i| allowed.contains(&i), None).map_err(|_| "line_mismatch")
        };
        let a = project(left, at)?[1];
        let b = project(right, end)?[0];
        if a > b || super::super::alignment_line::inside_compound(alignment.engine, a) {
            return Err("line_mismatch".into());
        }
        Ok(self.class)
    }

    pub(crate) fn frames(&self, rate: u32) -> Result<u32, String> {
        let count = u64::from(self.core[1] - self.core[0]) * u64::from(rate);
        ((count + u64::from(self.rate / 2)) / u64::from(self.rate)).try_into().map_err(|_| UNVERIFIED.into())
    }
}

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
