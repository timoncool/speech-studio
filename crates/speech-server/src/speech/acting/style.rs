use super::raw_take::Native;
use crate::performance::features::{self, Missing, StyleReport, Tone};
use crate::performance::types::{digest, Availability, PerformanceSample, Purpose, Storage, StyleRevision};
use crate::speech::{storage, SpeechProject};
use std::path::Path;

pub(in crate::speech) fn tone(language: &str) -> Tone {
    let code = crate::speech::project::TakeOrigin::language_code(language);
    match code.as_deref().and_then(|tag| tag.split('-').next()) {
        Some("ru" | "en" | "de" | "es" | "fr" | "pt" | "it") => Tone::NonTonal,
        _ => Tone::Review,
    }
}

pub(in crate::speech) fn sample_tone(sample: &PerformanceSample) -> Tone {
    if sample.segments.iter().any(|s| !s.confirmed || s.sample_lang != sample.sample_lang) {
        return Tone::Review;
    }
    tone(&sample.sample_lang)
}

pub(in crate::speech) fn observation(pid: &str, sample: &PerformanceSample) -> Result<String, String> {
    let identity = (features::VERSION, pid, &sample.id, sample.rev, &sample.audio);
    Ok(digest(&serde_json::to_string(&identity).map_err(|e| e.to_string())?))
}

pub(in crate::speech) fn measure(
    native: Native, observation: &str, tone: Tone, include_pitch: bool, cancelled: impl Fn() -> bool,
) -> Result<StyleReport, Missing> {
    let Native { pcm, rate, cut } = native;
    if cut[1].checked_sub(cut[0]) != Some(pcm.len()) {
        return Err(Missing::Boundary);
    }
    let analysis = if include_pitch && tone == Tone::NonTonal {
        features::analyze_until(&pcm, rate, &cancelled)?
    } else {
        features::analyze_rhythm_until(&pcm, rate, &cancelled)?
    };
    drop(pcm);
    if cancelled() { return Err(Missing::Cancelled); }
    analysis.style(observation, tone, include_pitch)
}

pub(in crate::speech) fn save(
    workspace: &Path, pid: &str, book: &SpeechProject, sample: &PerformanceSample, report: &StyleReport,
) -> Result<(), String> {
    let expected = observation(pid, sample)?;
    if sample.purpose != Purpose::Style || !sample.consent || report.features.is_empty()
        || report.features.values().any(|f| f.observations.as_slice() != [expected.as_str()])
        || report.version != features::VERSION || sample_tone(sample) != report.tone
    {
        return Err("request_conflict".into());
    }
    let mut updated = book.clone();
    if updated.performance.is_none() {
        updated.performance = Some(serde_json::from_str(r#"{"schema":1}"#).map_err(|e| e.to_string())?);
    }
    let doc = updated.performance.as_mut().ok_or("acting_unavailable")?;
    let samples = doc.samples.get_or_insert_with(Vec::new);
    match sample.storage {
        Storage::Parameters if sample.availability == Availability::Detached
            && sample.asset_id.is_none() && sample.transcript.is_none()
            && !samples.iter().any(|s| s.id == sample.id) => samples.push(sample.clone()),
        Storage::Project if samples.contains(sample) => (),
        _ => return Err("request_conflict".into()),
    }
    let styles = doc.styles.get_or_insert_with(Vec::new);
    if styles.iter().any(|style| style.id == sample.id && style.rev == sample.rev) {
        return Err("request_conflict".into());
    }
    styles.push(StyleRevision {
        id: sample.id.clone(), rev: sample.rev, name: sample.id.clone(),
        sample_lang: sample.sample_lang.clone(), purpose: Purpose::Style,
        features: report.features.clone(), analyzer_version: report.version.into(),
    });
    storage::save_samples(workspace, pid, &updated, &[])
}
