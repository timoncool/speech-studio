//! Detached comparison. Only the numeric report and closed diagnostic codes leave this module.
use super::features::{self, Analysis, Missing, ReviewedRhythm, RhythmPreview, StyleReport, Tone};
use super::types::{
    line_language_plan_digest, scalar_slice, AudioSegment, AudioSlice, Focus, FrozenTake,
    LanguagePlan, LineReviewContext, LineReviewEvidence, Origin, Qc, Reading,
};
use serde::Serialize;

pub struct Take<'a> {
    pub saved: FrozenTake,
    pub text: &'a str,
    pub reading: Reading,
    pub languages: LanguagePlan,
    pub engine: &'a str,
    pub build: &'a str,
    pub model_hash: &'a str,
    pub parameters_hash: &'a str,
    pub seed: u64,
    pub context_hash: &'a str,
    pub reference: Option<AudioSlice>,
    pub cohort: &'a str,
    pub budget: u32,
    pub measured: Observations<'a>,
}

/// Source intervals partition the selected reading, timings are absolute native frames.
pub struct Part<'a> {
    pub source: [u32; 2],
    pub timing: AudioSegment,
    pub heard: Result<&'a str, Missing>,
}

pub struct Observations<'a> {
    pub audio: AudioSlice,
    pub parts: Vec<Part<'a>>,
    pub qc: Qc,
    pub listener: Option<Vec<ListenerIssue>>,
    pub analysis: Result<Analysis, Missing>,
    pub style: Result<StyleReport, Missing>,
    pub rhythm: Result<ReviewedRhythm<'a>, Missing>,
    pub pauses: Result<RhythmPreview, Missing>,
    pub focus: Option<FocusMeasurement<'a>>,
    pub voice: Option<VoiceVector<'a>>,
}

pub struct FocusMeasurement<'a> {
    pub target: &'a Focus,
    pub review: &'a LineReviewEvidence,
    pub context: &'a LineReviewContext,
    pub prominence_db: Result<f64, Missing>,
}

pub struct Neutral<'a> {
    pub reading: &'a Reading,
    pub confirmed: bool,
    pub analysis: &'a Analysis,
}

pub struct VoiceVector<'a> {
    pub permitted: bool,
    pub independent: bool,
    pub extractor: &'a str,
    pub values: &'a [f32],
}

pub struct VoiceCalibration<'a> {
    pub voice_fingerprint: &'a str,
    pub speech_lang: &'a str,
    pub profile: &'a str,
    pub extractor: &'a str,
    pub dimensions: usize,
}

pub struct Comparison<'a> {
    pub control: &'a Take<'a>,
    pub attempt: &'a Take<'a>,
    pub focus: Option<&'a Focus>,
    pub neutral: Option<Neutral<'a>>,
    pub calibration: Option<VoiceCalibration<'a>>,
    pub cancelled: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Excluded,
    Listen,
    Comparable,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mismatch {
    Cancelled,
    SameTake,
    Role,
    Reading,
    State,
    Engine,
    Parameters,
    Seed,
    Context,
    Voice,
    Reference,
    Cohort,
    Budget,
    Segments,
    ControlSlice,
    AttemptSlice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenerIssue {
    Language,
    Words,
    Stress,
    LexicalTone,
    Identity,
    Artifacts,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lexical {
    Wer(f64),
    Cer(f64),
    UnknownLanguage,
    Unavailable(Missing),
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Checks {
    pub segments: Vec<Lexical>,
    pub qc: Qc,
    pub listener: Option<Vec<ListenerIssue>>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Pair<T> {
    pub control: T,
    pub attempt: T,
}

type Metric = Result<Pair<f64>, Pair<Option<Missing>>>;

#[derive(Debug, PartialEq, Serialize)]
pub struct Measurements {
    pub active_per_s: Metric,
    pub inner_fraction: Metric,
    pub span_st: Metric,
    pub final_st_per_s: Metric,
    pub contrast_db: Metric,
    pub focus_db: Option<Metric>,
    pub cosine: Result<f64, Missing>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Report {
    pub outcome: Outcome,
    pub mismatches: Vec<Mismatch>,
    pub checks: Option<Pair<Checks>>,
    pub measurements: Option<Measurements>,
    pub authorizes_adoption: bool,
}

fn valid_audio(audio: &AudioSlice) -> bool {
    audio.from < audio.to && audio.sample_rate > 0
        && !audio.hash.trim().is_empty() && !audio.format.trim().is_empty()
}

fn same_slice(take: &Take<'_>) -> bool {
    let audio = &take.saved.audio;
    if !valid_audio(audio) || *audio != take.measured.audio {
        return false;
    }
    let Ok(analysis) = &take.measured.analysis else {
        return true;
    };
    let cut = [audio.from as usize, audio.to as usize];
    let samples = (audio.to - audio.from) as u64 * features::RATE as u64 / audio.sample_rate as u64;
    analysis.native_interval(cut, cut).is_ok() && samples.abs_diff(analysis.samples as u64) <= 1
}

fn valid_segments(take: &Take<'_>) -> bool {
    let mut scalar = 0;
    let mut frame = take.saved.audio.from;
    let mut boundaries = vec![0];
    for part in &take.measured.parts {
        let [from, to] = part.source;
        let time = &part.timing;
        if from != scalar || from >= to || !time.confirmed || time.from < frame
            || time.from >= time.to || time.to > take.saved.audio.to
            || time.sample_lang.trim().is_empty()
            || time.sample_lang != take.languages.speech_at(from).effective
        {
            return false;
        }
        scalar = to;
        frame = time.to;
        boundaries.push(to);
    }
    scalar > 0 && scalar as usize == take.text.chars().count()
        && take.languages.check(take.text, &take.reading, &|n| boundaries.binary_search(&n).is_ok()).is_ok()
}

fn compatible(control: &Take<'_>, attempt: &Take<'_>) -> Vec<Mismatch> {
    let (a, b) = (&control.saved, &attempt.saved);
    let mut reasons = Vec::new();
    let mut require = |matches: bool, reason| {
        if !matches {
            reasons.push(reason);
        }
    };
    let same = |left: &str, right: &str| !left.trim().is_empty() && left == right;
    require(a.take != 0 && b.take != 0 && a.take != b.take && a.audio != b.audio, Mismatch::SameTake);
    require(same(&a.character_id, &b.character_id), Mismatch::Role);
    require(same(&a.block, &b.block) && same(control.text, attempt.text)
        && control.reading == attempt.reading && control.languages == attempt.languages
        && same(&a.speech_lang, &b.speech_lang) && a.speech_lang == control.languages.speech_lang.effective
        && same(&a.profile, &b.profile) && a.profile == control.languages.profile.id, Mismatch::Reading);
    require(a.scene_id == b.scene_id && a.mood_id == b.mood_id && a.style_rev == b.style_rev, Mismatch::State);
    require(same(control.engine, attempt.engine) && same(control.build, attempt.build)
        && same(control.model_hash, attempt.model_hash), Mismatch::Engine);
    require(same(control.parameters_hash, attempt.parameters_hash), Mismatch::Parameters);
    require(control.seed == attempt.seed, Mismatch::Seed);
    require(same(control.context_hash, attempt.context_hash), Mismatch::Context);
    require(same(&a.voice_fingerprint, &b.voice_fingerprint), Mismatch::Voice);
    require(control.reference == attempt.reference
        && control.reference.as_ref().is_none_or(valid_audio), Mismatch::Reference);
    require(same(control.cohort, attempt.cohort), Mismatch::Cohort);
    require(control.budget > 0 && control.budget == attempt.budget, Mismatch::Budget);
    require(valid_segments(control) && valid_segments(attempt)
        && control.measured.parts.iter().map(|p| p.source)
            .eq(attempt.measured.parts.iter().map(|p| p.source)), Mismatch::Segments);
    require(same_slice(control), Mismatch::ControlSlice);
    require(same_slice(attempt), Mismatch::AttemptSlice);
    reasons
}

fn edit_rate<T: Eq>(expected: &[T], heard: &[T]) -> Result<f64, Missing> {
    if expected.is_empty() || heard.is_empty() {
        return Err(Missing::Insufficient);
    }
    let mut row: Vec<_> = (0..=heard.len()).collect();
    for (i, token) in expected.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, actual) in heard.iter().enumerate() {
            let substitution = diagonal + usize::from(token != actual);
            diagonal = row[j + 1];
            row[j + 1] = substitution.min(1 + diagonal.min(row[j]));
        }
    }
    Ok(row[heard.len()] as f64 / expected.len() as f64)
}

fn lexical(text: &str, part: &Part<'_>, metric: &str) -> Result<Lexical, Missing> {
    let expected = scalar_slice(text, part.source).map_err(|_| Missing::Boundary)?;
    let language = part.timing.sample_lang.as_str();
    match (language.split('-').next(), metric) {
        (Some(code), "word") if Tone::for_language(code) == Tone::NonTonal => {
            let normalize = |s: &str| {
                let lower = s.to_lowercase();
                if code == "ru" { lower.replace(['+', '\u{301}'], "") } else { lower }
            };
            let expected = normalize(expected);
            let heard = normalize(part.heard?);
            fn words(s: &str) -> Vec<&str> {
                s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect()
            }
            edit_rate(&words(&expected), &words(&heard)).map(Lexical::Wer)
        }
        (Some("zh"), "normalized_scalar") => {
            let scalars = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<Vec<_>>();
            edit_rate(&scalars(expected), &scalars(part.heard?)).map(Lexical::Cer)
        }
        _ => Ok(Lexical::UnknownLanguage),
    }
}

impl Checks {
    fn for_take(take: &Take<'_>) -> Self {
        Self {
            segments: take.measured.parts.iter()
                .map(|part| lexical(take.text, part, &take.languages.profile.metric_unit).unwrap_or_else(Lexical::Unavailable))
                .collect(),
            qc: take.measured.qc,
            listener: take.measured.listener.clone(),
        }
    }

    fn rejected(&self) -> bool {
        self.qc == Qc::Failed || self.listener.as_ref().is_some_and(|issues| !issues.is_empty())
    }

    fn clear(&self) -> bool {
        self.qc == Qc::Passed && self.listener.as_ref().is_some_and(Vec::is_empty)
            && self.segments.iter().all(|s| matches!(s, Lexical::Wer(0.0) | Lexical::Cer(0.0)))
    }
}

fn paired(control: Result<f64, Missing>, attempt: Result<f64, Missing>) -> Metric {
    match (control, attempt) {
        (Ok(control), Ok(attempt)) => Ok(Pair { control, attempt }),
        _ => Err(Pair { control: control.err(), attempt: attempt.err() }),
    }
}

fn finite(value: f64) -> Result<f64, Missing> {
    value.is_finite().then_some(value).ok_or(Missing::InvalidInput)
}

fn reliable(analysis: &Analysis) -> Result<(), Missing> {
    let melody = analysis.melody?;
    if !(0.0..=1.0).contains(&melody.coverage) || !(0.0..=1.0).contains(&melody.confidence)
        || !melody.span_st.is_finite() || melody.span_st < 0.0
    {
        return Err(Missing::InvalidInput);
    }
    if melody.coverage < 0.70 {
        return Err(Missing::Insufficient);
    }
    Ok(())
}

impl Take<'_> {
    pub fn observation_id(audio: &AudioSlice) -> String {
        format!("{}:{}:{}:{}:{}", audio.hash, audio.from, audio.to, audio.sample_rate, audio.format)
    }

    fn style(&self) -> Result<&StyleReport, Missing> {
        let report = self.measured.style.as_ref().map_err(|&e| e)?;
        if report.version != features::VERSION {
            return Err(Missing::Incompatible);
        }
        Ok(report)
    }

    fn point(&self, key: &str) -> Result<f64, Missing> {
        let report = self.style()?;
        if let Some(&reason) = report.unavailable.get(key) {
            return Err(reason);
        }
        let feature = report.features.get(key).ok_or(Missing::Insufficient)?;
        if feature.origin != Origin::Measured
            || feature.observations != [Self::observation_id(&self.measured.audio)]
        {
            return Err(Missing::Unverified);
        }
        if feature.low != feature.high || !(0.0..=1.0).contains(&feature.confidence)
            || (key != "final_st_per_s" && feature.low < 0.0)
        {
            return Err(Missing::InvalidInput);
        }
        finite(feature.low)
    }

    fn pitch(&self, key: &str, neutral: Option<&Neutral<'_>>) -> Result<f64, Missing> {
        let report = self.style()?;
        let analysis = self.measured.analysis.as_ref().map_err(|&e| e)?;
        match report.tone {
            Tone::Review => Err(Missing::LexicalTone),
            Tone::NonTonal => {
                if let Some(reason) = report.pitch_missing {
                    return Err(reason);
                }
                if self.measured.parts.iter().any(|p| Tone::for_language(&p.timing.sample_lang) != Tone::NonTonal) {
                    return Err(Missing::LexicalTone);
                }
                reliable(analysis)?;
                self.point(key)
            }
            Tone::MatchedNeutral => {
                // Style intentionally withholds tonal pitch. Only line residuals are comparable.
                for reason in [report.pitch_missing, report.unavailable.get(key).copied()] {
                    let reason = reason.ok_or(Missing::Unverified)?;
                    if reason != Missing::LexicalTone {
                        return Err(reason);
                    }
                }
                let base = neutral.filter(|n| n.confirmed && n.reading == &self.reading)
                    .ok_or(Missing::Unverified)?;
                reliable(analysis)?;
                reliable(base.analysis)?;
                let relative = analysis.line_pitch(report.tone, Some(base.analysis))?;
                finite(if key == "span_st" { relative.span_st } else { relative.final_st_per_s? })
            }
        }
    }

    fn pace(&self) -> Result<f64, Missing> {
        let pace = self.measured.rhythm.as_ref().map_err(|&e| e)?.pace;
        if pace.rule.version.trim().is_empty()
            || self.measured.parts.iter().any(|p| p.timing.sample_lang != pace.rule.language)
        {
            return Err(Missing::Incompatible);
        }
        if !pace.full_per_s.is_finite() || pace.full_per_s <= 0.0 || pace.active_per_s < pace.full_per_s {
            return Err(Missing::InvalidInput);
        }
        finite(pace.active_per_s)
    }

    fn pause_fraction(&self) -> Result<f64, Missing> {
        let preview = self.measured.pauses.as_ref().map_err(|&e| e)?;
        let fraction = preview.inner_fraction;
        if !(0.0..1.0).contains(&fraction) || (fraction == 0.0) != (preview.pauses == 0) {
            return Err(Missing::InvalidInput);
        }
        Ok(fraction)
    }

    fn focus_db(&self, target: &Focus) -> Result<f64, Missing> {
        target.check(self.text).map_err(|_| Missing::Boundary)?;
        let evidence = self.measured.focus.as_ref().ok_or(Missing::Unverified)?;
        let context = evidence.context;
        if evidence.target != target || context.audio != self.saved.audio
            || context.block_id != self.saved.block || context.selected != self.reading.selected
            || context.original != self.reading.original || context.prepared_digest != self.reading.prepared_digest
            || context.language_plan_digest != line_language_plan_digest(&self.languages).map_err(|_| Missing::InvalidInput)?
            || evidence.review.revalidate(context).is_err()
        {
            return Err(Missing::Unverified);
        }
        if !evidence.review.contains_focus(target) {
            return Err(Missing::Boundary);
        }
        finite(evidence.prominence_db?)
    }
}

fn cosine(pair: &Comparison<'_>) -> Result<f64, Missing> {
    let calibration = pair.calibration.as_ref().ok_or(Missing::Unverified)?;
    let saved = &pair.control.saved;
    if calibration.voice_fingerprint != saved.voice_fingerprint
        || calibration.speech_lang != saved.speech_lang || calibration.profile != saved.profile
        || calibration.extractor.trim().is_empty() || calibration.dimensions == 0
    {
        return Err(Missing::Incompatible);
    }
    let a = pair.control.measured.voice.as_ref().ok_or(Missing::Insufficient)?;
    let b = pair.attempt.measured.voice.as_ref().ok_or(Missing::Insufficient)?;
    if [a, b].iter().any(|v| !v.permitted || !v.independent) {
        return Err(Missing::Excluded);
    }
    if [a, b].iter().any(|v| v.extractor != calibration.extractor || v.values.len() != calibration.dimensions) {
        return Err(Missing::Incompatible);
    }
    let (mut xy, mut xx, mut yy) = (0.0, 0.0, 0.0);
    for (&x, &y) in a.values.iter().zip(b.values) {
        let (x, y) = (x as f64, y as f64);
        xy += x * y;
        xx += x * x;
        yy += y * y;
    }
    if xx == 0.0 || yy == 0.0 {
        return Err(Missing::InvalidInput);
    }
    finite(xy / (xx * yy).sqrt()).map(|v| v.clamp(-1.0, 1.0))
}

impl Observations<'_> {
    fn cancelled(&self) -> bool {
        matches!(self.analysis, Err(Missing::Cancelled))
            || matches!(self.style, Err(Missing::Cancelled))
            || matches!(self.rhythm, Err(Missing::Cancelled))
            || matches!(self.pauses, Err(Missing::Cancelled))
            || self.parts.iter().any(|p| p.heard == Err(Missing::Cancelled))
            || self.focus.as_ref().is_some_and(|f| f.prominence_db == Err(Missing::Cancelled))
    }
}

pub fn compare(pair: &Comparison<'_>) -> Report {
    let (a, b) = (pair.control, pair.attempt);
    let mismatches = if pair.cancelled || a.measured.cancelled() || b.measured.cancelled() {
        vec![Mismatch::Cancelled]
    } else {
        compatible(a, b)
    };
    if !mismatches.is_empty() {
        return Report {
            outcome: Outcome::Excluded,
            mismatches,
            checks: None,
            measurements: None,
            authorizes_adoption: false,
        };
    }

    let checks = Pair { control: Checks::for_take(a), attempt: Checks::for_take(b) };
    let incompatible = Err(Missing::Incompatible);
    let active_per_s = match (&a.measured.rhythm, &b.measured.rhythm) {
        (Ok(x), Ok(y)) if x.pace.rule != y.pace.rule => paired(incompatible, incompatible),
        _ => paired(a.pace(), b.pace()),
    };
    let pitch = |key| match (a.style(), b.style()) {
        (Ok(x), Ok(y)) if x.tone != y.tone => paired(incompatible, incompatible),
        _ => paired(a.pitch(key, pair.neutral.as_ref()), b.pitch(key, pair.neutral.as_ref())),
    };
    let metrics = Measurements {
        active_per_s,
        inner_fraction: paired(a.pause_fraction(), b.pause_fraction()),
        span_st: pitch("span_st"),
        final_st_per_s: pitch("final_st_per_s"),
        contrast_db: paired(a.point("contrast_db"), b.point("contrast_db")),
        focus_db: pair.focus.map(|target| paired(a.focus_db(target), b.focus_db(target))),
        cosine: cosine(pair),
    };
    let outcome = if checks.control.rejected() || checks.attempt.rejected() {
        Outcome::Excluded
    } else if checks.control.clear() && checks.attempt.clear()
        && metrics.active_per_s.is_ok() && metrics.inner_fraction.is_ok()
        && metrics.span_st.is_ok() && metrics.contrast_db.is_ok()
        && metrics.focus_db.as_ref().is_none_or(Result::is_ok)
        && (pair.calibration.is_none() || metrics.cosine.is_ok())
    {
        Outcome::Comparable
    } else {
        Outcome::Listen
    };
    Report {
        outcome,
        mismatches,
        checks: Some(checks),
        measurements: Some(metrics),
        authorizes_adoption: false,
    }
}

#[cfg(test)]
#[path = "score_tests.rs"]
mod tests;
