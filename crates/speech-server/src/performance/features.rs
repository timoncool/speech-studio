//! Local measurements. Only the relative style summary crosses the observation boundary.
use super::types::{Feature, Origin};
use crate::audio::flags;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub const VERSION: &str = "acting-yin-16k-v1";
pub const RATE: u32 = 16_000;
const HOP: usize = RATE as usize / 100;
const WINDOW: usize = 640;
const MAX_LAG: usize = (RATE as usize).div_ceil(65) + 1;
const SUPPORT: usize = WINDOW + MAX_LAG;
const MIN_FRAMES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Missing {
    InvalidInput,
    Cancelled,
    TooLong,
    Silence,
    Clipped,
    Boundary,
    Aperiodic,
    Insufficient,
    Unverified,
    Incompatible,
    LexicalTone,
    Excluded,
}

type Measurement<T> = Result<T, Missing>;
pub type Interval = [usize; 2];

#[derive(Clone, Copy, Debug)]
pub struct Pitch {
    pub hz: f64,
    pub confidence: f64,
    pub relative_st: Measurement<f64>,
}

#[derive(Debug)]
pub struct Frame {
    pub samples: Interval,
    pub active: bool,
    pub relative_db: Measurement<f64>,
    pub pitch: Measurement<Pitch>,
}

#[derive(Clone, Copy, Debug)]
pub struct Melody {
    pub median_hz: f64,
    pub span_st: f64,
    pub coverage: f64,
    pub confidence: f64,
    pub final_st_per_s: Measurement<f64>,
}

#[derive(Debug)]
pub struct Analysis {
    pub frames: Vec<Frame>,
    pub melody: Measurement<Melody>,
    pub contrast_db: Measurement<f64>,
    pub active_samples: usize,
    pub samples: usize,
    native_rate: u32,
    native_samples: usize,
}

pub fn admit_native_pcm(pcm: &[f32]) -> Measurement<()> {
    if pcm.is_empty() || pcm.iter().any(|v| !v.is_finite()) {
        return Err(Missing::InvalidInput);
    }
    if pcm.iter().any(|v| v.abs() >= 0.999) {
        return Err(Missing::Clipped);
    }
    Ok(())
}

pub fn analyze(pcm: &[f32], sample_rate: u32) -> Measurement<Analysis> {
    analyze_until(pcm, sample_rate, || false)
}

pub fn analyze_until(pcm: &[f32], sample_rate: u32, cancelled: impl Fn() -> bool) -> Measurement<Analysis> {
    measure(pcm, sample_rate, true, cancelled)
}

pub fn analyze_rhythm(pcm: &[f32], sample_rate: u32) -> Measurement<Analysis> {
    analyze_rhythm_until(pcm, sample_rate, || false)
}

pub fn analyze_rhythm_until(pcm: &[f32], sample_rate: u32, cancelled: impl Fn() -> bool) -> Measurement<Analysis> {
    measure(pcm, sample_rate, false, cancelled)
}

fn measure(pcm: &[f32], sample_rate: u32, pitch: bool, cancelled: impl Fn() -> bool) -> Measurement<Analysis> {
    if cancelled() {
        return Err(Missing::Cancelled);
    }
    if !(8_000..=96_000).contains(&sample_rate) {
        return Err(Missing::InvalidInput);
    }
    if pcm.len() > 120 * sample_rate as usize {
        return Err(Missing::TooLong);
    }
    admit_native_pcm(pcm)?;
    let mut converted = Vec::new();
    let x = if sample_rate == RATE {
        pcm
    } else {
        let mut stopped = false;
        audio_post::resample::mono_pieces(pcm, sample_rate, RATE, |piece| {
            stopped = cancelled();
            if stopped {
                anyhow::bail!("cancelled");
            }
            converted.extend_from_slice(piece);
            Ok(())
        })
        .map_err(|_| if stopped { Missing::Cancelled } else { Missing::InvalidInput })?;
        admit_native_pcm(&converted)?;
        converted.as_slice()
    };
    if cancelled() {
        return Err(Missing::Cancelled);
    }

    let qc = flags::measure(x, RATE, false, false);
    // QC seconds are already local and lie on the sample grid, including the partial last hop.
    let sample = |seconds: f64| (seconds * RATE as f64).round() as usize;
    let speech = sample(qc.speech_start_s)..sample(qc.speech_end_s);
    let mut quiet = qc.quiet.iter().map(|&(a, b)| sample(a)..sample(b)).peekable();
    let mut frames = Vec::with_capacity(x.len().div_ceil(HOP));
    let mut levels = Vec::new();
    let mut active_samples = 0;
    for (i, chunk) in x.chunks(HOP).enumerate() {
        if cancelled() {
            return Err(Missing::Cancelled);
        }
        let start = i * HOP;
        while quiet.peek().is_some_and(|gap| gap.end <= start) {
            quiet.next();
        }
        let active = speech.contains(&start) && !quiet.peek().is_some_and(|gap| gap.contains(&start));
        let level = if active {
            active_samples += chunk.len();
            let power = chunk.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / chunk.len() as f64;
            let db = 10.0 * power.log10();
            levels.push(db);
            Ok(db)
        } else {
            Err(Missing::Silence)
        };
        frames.push(Frame {
            samples: [start, start + chunk.len()],
            active,
            relative_db: level,
            pitch: Err(if !pitch { Missing::Excluded } else if active { Missing::Boundary } else { Missing::Silence }),
        });
    }
    let contrast_db = if levels.len() >= MIN_FRAMES {
        levels.sort_by(f64::total_cmp);
        let median = percentile(&levels, 0.5);
        for frame in &mut frames {
            frame.relative_db = frame.relative_db.map(|db| db - median);
        }
        Ok(percentile(&levels, 0.9) - percentile(&levels, 0.1))
    } else {
        for frame in frames.iter_mut().filter(|f| f.active) {
            frame.relative_db = Err(Missing::Insufficient);
        }
        Err(if levels.is_empty() { Missing::Silence } else { Missing::Insufficient })
    };
    let melody = if pitch {
        for (i, window) in x.windows(SUPPORT).step_by(HOP).enumerate() {
            if cancelled() {
                return Err(Missing::Cancelled);
            }
            if frames[i..i + SUPPORT.div_ceil(HOP)].iter().all(|f| f.active) {
                frames[i + SUPPORT / 2 / HOP].pitch = yin(window);
            }
        }
        summarize_pitch(&mut frames, levels.len())
    } else {
        Err(Missing::Excluded)
    };
    Ok(Analysis {
        frames, melody, contrast_db, active_samples, samples: x.len(),
        native_rate: sample_rate, native_samples: pcm.len(),
    })
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let index = fraction * (sorted.len() - 1) as f64;
    sorted[index.floor() as usize] * (1.0 - index.fract()) + sorted[index.ceil() as usize] * index.fract()
}

fn yin(window: &[f32]) -> Measurement<Pitch> {
    let mut sum = 0.0;
    let mut differences = [0.0; MAX_LAG + 1];
    let mut cmnd = [1.0; MAX_LAG + 1];
    for lag in 1..=MAX_LAG {
        let diff = window[..WINDOW].iter().zip(&window[lag..])
            .map(|(&x, &y)| (x as f64 - y as f64).powi(2))
            .sum::<f64>();
        sum += diff;
        differences[lag] = diff;
        if sum > 0.0 {
            cmnd[lag] = lag as f64 * diff / sum;
        }
        let k = lag - 1;
        if k < 1 || cmnd[k] >= 0.15 || cmnd[k] >= cmnd[k - 1] || cmnd[k] > cmnd[lag] {
            continue;
        }
        // Select on CMND but refine on the unbiased difference. A short first period
        // is out of band, not permission to look for a longer multiple.
        let (left, center, right) = (differences[k - 1], differences[k], differences[k + 1]);
        let curvature = left + right - 2.0 * center;
        if curvature <= 0.0 {
            return Err(Missing::Aperiodic);
        }
        let period = k as f64 + (left - right) / (2.0 * curvature);
        let hz = RATE as f64 / period;
        if !(64.999..=500.001).contains(&hz) {
            return Err(Missing::Aperiodic);
        }
        return Ok(Pitch {
            hz: hz.clamp(65.0, 500.0),
            confidence: 1.0 - cmnd[k],
            relative_st: Err(Missing::Insufficient),
        });
    }
    Err(Missing::Aperiodic)
}

fn summarize_pitch(frames: &mut [Frame], active: usize) -> Measurement<Melody> {
    if active == 0 {
        return Err(Missing::Silence);
    }
    let mut hz: Vec<_> = frames.iter().filter_map(|f| f.pitch.ok().map(|p| p.hz)).collect();
    if hz.is_empty() && frames.iter().any(|f| matches!(f.pitch, Err(Missing::Aperiodic))) {
        return Err(Missing::Aperiodic);
    }
    if hz.len() < MIN_FRAMES {
        return Err(Missing::Insufficient);
    }
    hz.sort_by(f64::total_cmp);
    let median_hz = percentile(&hz, 0.5);
    let mut confidence = 0.0;
    for pitch in frames.iter_mut().filter_map(|f| f.pitch.as_mut().ok()) {
        pitch.relative_st = Ok(12.0 * (pitch.hz / median_hz).log2());
        confidence += pitch.confidence;
    }
    let tail: Vec<_> = frames.iter().rev()
        .skip_while(|f| !f.active)
        .skip_while(|f| matches!(f.pitch, Err(Missing::Boundary)))
        .map_while(|f| f.pitch.ok()?.relative_st.ok())
        .take(20)
        .collect();
    let final_st_per_s = if tail.len() < MIN_FRAMES {
        Err(Missing::Insufficient)
    } else {
        let midpoint = (tail.len() - 1) as f64 / 2.0;
        let mut covariance = 0.0;
        let mut variance = 0.0;
        for (i, st) in tail.iter().enumerate() {
            let time = (midpoint - i as f64) * HOP as f64 / RATE as f64;
            covariance += time * st;
            variance += time * time;
        }
        Ok(covariance / variance)
    };
    Ok(Melody {
        median_hz,
        span_st: 12.0 * (percentile(&hz, 0.9) / percentile(&hz, 0.1)).log2(),
        confidence: confidence / active as f64,
        coverage: hz.len() as f64 / active as f64,
        final_st_per_s,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapKind {
    Inserted,
    Edge,
    Between(usize),
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    pub samples: Interval,
    pub kind: GapKind,
}

#[derive(Debug)]
pub struct RhythmPreview {
    pub inner_fraction: f64,
    pub pauses: usize,
}

impl Analysis {
    /// Both inputs are absolute native samples; the result is local to this buffer.
    pub fn native_interval(&self, cut: Interval, interval: Interval) -> Measurement<Interval> {
        let [from, to] = cut;
        let [a, b] = interval;
        if from >= to || a < from || a >= b || b > to || (to - from).abs_diff(self.native_samples) > 1 {
            return Err(Missing::Boundary);
        }
        let scale = |n: usize| (n as u64 * RATE as u64 / self.native_rate as u64) as usize;
        if scale(to - from).abs_diff(self.samples) > 1 {
            return Err(Missing::Boundary);
        }
        let start = scale(a - from);
        let end = if b == to { self.samples } else { scale(b - from) };
        if start >= end || end > self.samples {
            return Err(Missing::Boundary);
        }
        Ok([start, end])
    }

    fn check_intervals(&self, intervals: &[Interval], active: bool) -> Measurement<()> {
        let mut previous = 0;
        for &[a, b] in intervals {
            if a < previous || a >= b || b > self.samples {
                return Err(Missing::Boundary);
            }
            if self.frames[a / HOP..=(b - 1) / HOP].iter().any(|f| f.active) != active {
                return Err(Missing::Unverified);
            }
            previous = b;
        }
        Ok(())
    }

    /// Only verified units and actual inserted silence in local sample coordinates.
    pub fn gaps(&self, confirmed: &[Interval], inserted: &[Interval]) -> Measurement<Vec<Gap>> {
        self.check_intervals(confirmed, true)?;
        self.check_intervals(inserted, false)?;
        for &[a, b] in inserted {
            let i = confirmed.partition_point(|unit| unit[1] <= a);
            if confirmed.get(i).is_some_and(|unit| unit[0] < b) {
                return Err(Missing::Boundary);
            }
        }
        let mut gaps = Vec::new();
        let mut inserts = inserted.iter().copied().peekable();
        for run in self.frames.chunk_by(|a, b| a.active == b.active) {
            if run[0].active {
                continue;
            }
            let mut start = run[0].samples[0];
            let end = run[run.len() - 1].samples[1];
            let i = confirmed.partition_point(|unit| unit[1] <= start);
            let kind = if start == 0 || end == self.samples {
                GapKind::Edge
            } else if i > 0 && i < confirmed.len() && end <= confirmed[i][0] {
                GapKind::Between(i - 1)
            } else {
                GapKind::Unconfirmed
            };
            while let Some([a, b]) = inserts.next_if(|&[a, _]| a < end) {
                if start < a {
                    gaps.push(Gap { samples: [start, a], kind });
                }
                gaps.push(Gap { samples: [a, b], kind: GapKind::Inserted });
                start = b;
            }
            if start < end {
                gaps.push(Gap { samples: [start, end], kind });
            }
        }
        Ok(gaps)
    }

    pub fn rhythm_preview(&self, inserted: &[Interval]) -> Measurement<RhythmPreview> {
        if self.active_samples == 0 {
            return Err(Missing::Silence);
        }
        let mut inner = 0;
        let mut pauses = 0;
        for gap in self.gaps(&[], inserted)? {
            if gap.kind == GapKind::Unconfirmed {
                inner += gap.samples[1] - gap.samples[0];
                pauses += 1;
            }
        }
        Ok(RhythmPreview {
            inner_fraction: inner as f64 / (inner + self.active_samples) as f64,
            pauses,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Word,
    Syllable,
    Mora,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaceRule<'a> {
    pub unit: Unit,
    pub language: &'a str,
    pub version: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub struct Pace<'a> {
    pub rule: PaceRule<'a>,
    pub full_per_s: f64,
    pub active_per_s: f64,
}

impl Analysis {
    pub fn measured_pace<'a>(&self, verified: &[Interval], rule: PaceRule<'a>) -> Measurement<Pace<'a>> {
        if rule.language.trim().is_empty() || rule.version.trim().is_empty() {
            return Err(Missing::InvalidInput);
        }
        self.check_intervals(verified, true)?;
        if verified.len() < 2 {
            return Err(Missing::Insufficient);
        }
        let count = verified.len() as f64 * RATE as f64;
        Ok(Pace {
            rule,
            full_per_s: count / self.samples as f64,
            active_per_s: count / self.active_samples as f64,
        })
    }

    pub fn k8_wpm(&self, confirmed_words: &[Interval]) -> Measurement<f64> {
        self.check_intervals(confirmed_words, true)?;
        if confirmed_words.len() < 2 {
            return Err(Missing::Insufficient);
        }
        let span = confirmed_words[confirmed_words.len() - 1][1] - confirmed_words[0][0];
        let excluded: usize = self.gaps(confirmed_words, &[])?.iter()
            .filter(|gap| matches!(gap.kind, GapKind::Between(_)))
            .map(|gap| gap.samples[1] - gap.samples[0])
            .filter(|&duration| duration >= RATE as usize / 4)
            .sum();
        Ok(60.0 * RATE as f64 * confirmed_words.len() as f64 / (span - excluded) as f64)
    }
}

#[derive(Debug, PartialEq)]
pub struct QcPrior {
    pub lufs: Option<f64>,
    pub secs_per_syllable: Option<f64>,
}

impl From<flags::Norm> for QcPrior {
    fn from(norm: flags::Norm) -> Self {
        Self {
            lufs: norm.lufs.filter(|v| v.is_finite()),
            secs_per_syllable: norm.secs_per_syllable.filter(|v| v.is_finite() && *v > 0.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Boundary {
    Word,
    Phrase,
    Sentence,
}

#[derive(Debug)]
pub struct PauseStats {
    pub boundaries: usize,
    pub pauses: usize,
    pub median_active_fraction: Measurement<f64>,
}

#[derive(Debug)]
pub struct ReviewedRhythm<'a> {
    pub pace: Pace<'a>,
    pub classes: BTreeMap<Boundary, PauseStats>,
}

impl Analysis {
    /// One reviewed class per junction of adjacent timed units, including junctions without a pause.
    pub fn reviewed_rhythm<'a>(
        &self,
        verified: &[Interval],
        rule: PaceRule<'a>,
        boundaries: &[Boundary],
        inserted: &[Interval],
    ) -> Measurement<ReviewedRhythm<'a>> {
        let pace = self.measured_pace(verified, rule)?;
        if boundaries.len() != verified.len() - 1 {
            return Err(Missing::Unverified);
        }
        let mut lengths = vec![0; boundaries.len()];
        for gap in self.gaps(verified, inserted)? {
            if let GapKind::Between(i) = gap.kind {
                lengths[i] += gap.samples[1] - gap.samples[0];
            }
        }
        let mut classes = BTreeMap::new();
        for class in [Boundary::Word, Boundary::Phrase, Boundary::Sentence] {
            let mut count = 0;
            let mut fractions = Vec::new();
            for (&kind, &length) in boundaries.iter().zip(&lengths) {
                if kind == class {
                    count += 1;
                    if length > 0 {
                        fractions.push(length as f64 / self.active_samples as f64);
                    }
                }
            }
            fractions.sort_by(f64::total_cmp);
            classes.insert(class, PauseStats {
                boundaries: count,
                pauses: fractions.len(),
                median_active_fraction: if fractions.is_empty() {
                    Err(Missing::Insufficient)
                } else {
                    Ok(percentile(&fractions, 0.5))
                },
            });
        }
        Ok(ReviewedRhythm { pace, classes })
    }
}

impl ReviewedRhythm<'_> {
    pub fn relative_to(&self, neutral: &Self, class: Boundary) -> Measurement<f64> {
        if self.pace.rule != neutral.pace.rule {
            return Err(Missing::Incompatible);
        }
        let demo = self.classes.get(&class).ok_or(Missing::Unverified)?;
        let base = neutral.classes.get(&class).ok_or(Missing::Unverified)?;
        if demo.boundaries == 0 || demo.boundaries != base.boundaries
            || demo.pauses != demo.boundaries || base.pauses != base.boundaries
        {
            return Err(Missing::Insufficient);
        }
        let pace_ratio = self.pace.active_per_s / neutral.pace.active_per_s;
        let ratio = (demo.median_active_fraction? / base.median_active_fraction?) / pace_ratio;
        if !(0.5..=2.0).contains(&ratio) {
            return Err(Missing::Incompatible);
        }
        Ok(ratio)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    NonTonal,
    Review,
    MatchedNeutral,
}

impl Tone {
    /// Shared by the analyzer, renderer and score. A language without reviewed
    /// intonation semantics cannot acquire automatic pitch control via a report.
    pub(crate) fn for_language(code: &str) -> Self {
        match code.split('-').next() {
            Some("ru" | "en" | "de" | "es" | "fr" | "pt" | "it") => Self::NonTonal,
            _ => Self::Review,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct StyleReport {
    pub version: &'static str,
    pub tone: Tone,
    pub pitch_missing: Option<Missing>,
    pub features: BTreeMap<String, Feature>,
    pub unavailable: BTreeMap<String, Missing>,
}

impl Analysis {
    fn reliable_melody(&self) -> Measurement<Melody> {
        let melody = self.melody?;
        if melody.coverage < 0.5 {
            return Err(Missing::Insufficient);
        }
        Ok(melody)
    }

    pub fn style(&self, observation_id: &str, tone: Tone, include_pitch: bool) -> Measurement<StyleReport> {
        if observation_id.trim().is_empty() {
            return Err(Missing::InvalidInput);
        }
        let pitch = if !include_pitch {
            Err(Missing::Excluded)
        } else if tone != Tone::NonTonal {
            Err(Missing::LexicalTone)
        } else {
            self.reliable_melody()
        };
        let mut report = StyleReport {
            version: VERSION,
            tone,
            pitch_missing: pitch.err(),
            features: BTreeMap::new(),
            unavailable: BTreeMap::new(),
        };
        let mut record = |key: &str, result: Measurement<(f64, f64)>| {
            match result {
                Ok((value, confidence)) => {
                    report.features.insert(key.into(), Feature {
                        low: value,
                        high: value,
                        confidence,
                        origin: Origin::Measured,
                        observations: vec![observation_id.into()],
                    });
                }
                Err(reason) => {
                    report.unavailable.insert(key.into(), reason);
                }
            }
        };
        record("contrast_db", self.contrast_db.map(|db| (db, 1.0)));
        record("span_st", pitch.map(|m| (m.span_st, m.confidence)));
        record("final_st_per_s", pitch.and_then(|m| Ok((m.final_st_per_s?, m.confidence))));
        Ok(report)
    }

    /// The caller has compared the reading and confirmed the neutral recording for this line.
    pub fn line_pitch(&self, tone: Tone, confirmed_neutral: Option<&Analysis>) -> Measurement<LinePitch> {
        match tone {
            Tone::Review => Err(Missing::LexicalTone),
            Tone::NonTonal => {
                let m = self.reliable_melody()?;
                Ok(LinePitch {
                    span_st: m.span_st,
                    final_st_per_s: m.final_st_per_s,
                    confidence: m.confidence,
                })
            }
            Tone::MatchedNeutral => {
                let base = confirmed_neutral.ok_or(Missing::Unverified)?.reliable_melody()?;
                let m = self.reliable_melody()?;
                Ok(LinePitch {
                    span_st: m.span_st - base.span_st,
                    final_st_per_s: m.final_st_per_s.and_then(|s| Ok(s - base.final_st_per_s?)),
                    confidence: m.confidence.min(base.confidence),
                })
            }
        }
    }
}

#[derive(Debug)]
pub struct LinePitch {
    pub span_st: f64,
    pub final_st_per_s: Measurement<f64>,
    pub confidence: f64,
}

#[derive(Debug)]
pub struct Observation<'a> {
    pub phrase_type: &'a str,
    pub language: &'a str,
    pub report: &'a StyleReport,
}

#[derive(Debug)]
pub struct Aggregate {
    pub median: f64,
    pub iqr: Feature,
}

pub fn aggregate(observations: &[Observation<'_>]) -> Measurement<BTreeMap<String, Aggregate>> {
    let first = observations.first().ok_or(Missing::Insufficient)?;
    if first.phrase_type.trim().is_empty() || first.language.trim().is_empty() {
        return Err(Missing::InvalidInput);
    }
    let mut ids = BTreeSet::new();
    let mut groups = BTreeMap::<String, Vec<&Feature>>::new();
    for observation in observations {
        let report = observation.report;
        if observation.language != first.language || observation.phrase_type != first.phrase_type
            || report.version != VERSION || report.tone != first.report.tone
        {
            return Err(Missing::Incompatible);
        }
        let feature = report.features.values().next().ok_or(Missing::Insufficient)?;
        let [id] = feature.observations.as_slice() else {
            return Err(Missing::InvalidInput);
        };
        if id.trim().is_empty() || !ids.insert(id) {
            return Err(Missing::InvalidInput);
        }
        for (key, point) in &report.features {
            if point.origin != Origin::Measured || point.observations != feature.observations
                || !point.low.is_finite() || point.low != point.high || !(0.0..=1.0).contains(&point.confidence)
            {
                return Err(Missing::InvalidInput);
            }
            groups.entry(key.clone()).or_default().push(point);
        }
    }
    let mut output = BTreeMap::new();
    for (key, points) in groups {
        let mut values: Vec<_> = points.iter().map(|p| p.low).collect();
        values.sort_by(f64::total_cmp);
        output.insert(key, Aggregate {
            median: percentile(&values, 0.5),
            iqr: Feature {
                low: percentile(&values, 0.25),
                high: percentile(&values, 0.75),
                confidence: points.iter().map(|p| p.confidence).fold(1.0, f64::min),
                origin: Origin::Measured,
                observations: points.iter().map(|p| p.observations[0].clone()).collect(),
            },
        });
    }
    Ok(output)
}

fn transfer(target: f64, demo: f64, neutral: f64, strength: f64) -> Measurement<f64> {
    if !(0.0..=1.0).contains(&strength)
        || [target, demo, neutral].iter().any(|&v| !v.is_finite() || v <= 0.0)
    {
        return Err(Missing::InvalidInput);
    }
    let result = target * (demo / neutral).powf(strength);
    if !result.is_finite() || result <= 0.0 {
        return Err(Missing::Incompatible);
    }
    Ok(result)
}

pub fn pace_target(target: Pace<'_>, demo: Pace<'_>, neutral: Pace<'_>, strength: f64) -> Measurement<f64> {
    if target.rule != demo.rule || demo.rule != neutral.rule {
        return Err(Missing::Incompatible);
    }
    transfer(target.active_per_s, demo.active_per_s, neutral.active_per_s, strength)
}

pub fn pitch_target(
    tone: Tone,
    role_span_st: f64,
    calibrated_range_st: [f64; 2],
    demo: &StyleReport,
    neutral: &StyleReport,
    strength: f64,
) -> Measurement<f64> {
    if [tone, demo.tone, neutral.tone].iter().any(|&t| t != Tone::NonTonal) {
        return Err(Missing::LexicalTone);
    }
    let [low, high] = calibrated_range_st;
    if !low.is_finite() || !high.is_finite() || low <= 0.0 || !(low..=high).contains(&role_span_st)
        || demo.version != VERSION || neutral.version != VERSION
    {
        return Err(Missing::Incompatible);
    }
    let span = |report: &StyleReport| -> Measurement<f64> {
        if let Some(reason) = report.pitch_missing {
            return Err(reason);
        }
        let feature = report.features.get("span_st").ok_or(Missing::Insufficient)?;
        if feature.low != feature.high || feature.origin != Origin::Measured {
            return Err(Missing::Incompatible);
        }
        Ok(feature.low)
    };
    let result = transfer(role_span_st, span(demo)?, span(neutral)?, strength)?;
    if !(low..=high).contains(&result) {
        return Err(Missing::Incompatible);
    }
    Ok(result)
}

#[cfg(test)]
#[path = "features_tests.rs"]
mod tests;
