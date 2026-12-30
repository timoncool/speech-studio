use super::raw_take::Native;
use crate::performance::features::{self, Missing, StyleReport, Tone};
use crate::performance::types::{digest, Availability, Mode, Origin, Performance, PerformanceSample, Purpose, Storage, StyleRevision};
use crate::speech::{project::SpeechProject, storage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::speech) enum Target {
    Default,
    Mood { mood_id: String, name: String },
    Block { block_id: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::speech) enum Change {
    Bind,
    Copy { name: String, axes: BTreeMap<String, f64> },
    Edit { name: String, axes: BTreeMap<String, f64> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::speech) struct Proposal {
    pub character_id: String,
    pub target: Target,
    pub style_rev: String,
    pub change: Change,
}

pub(in crate::speech) fn revision<'a>(doc: &'a Performance, key: &str) -> Result<&'a StyleRevision, String> {
    doc.styles.iter().flatten().find(|s| format!("{}@{}", s.id, s.rev) == key)
        .filter(|s| s.purpose == Purpose::Style && !s.features.is_empty())
        .ok_or_else(|| "missing_style".into())
}

pub(in crate::speech) fn manual(style: &StyleRevision) -> bool {
    style.analyzer_version == features::VERSION && !style.features.is_empty()
        && style.features.values().all(|p| p.origin == Origin::User && p.observations.is_empty()
            && p.low.is_finite() && p.low == p.high && p.confidence == 0.0)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name && name.len() <= 256 && !name.chars().any(char::is_control)
}

impl Proposal {
    pub(in crate::speech) fn draft(&self, doc: &Performance, id: &str) -> Result<StyleRevision, String> {
        let mut draft = revision(doc, &self.style_rev)?.clone();
        let (name, axes) = match &self.change {
            Change::Bind => return Ok(draft),
            Change::Copy { name, axes } => {
                if doc.styles.iter().flatten().any(|s| s.id == id)
                    || doc.samples.iter().flatten().any(|s| s.id == id)
                {
                    return Err("invalid_style".into());
                }
                draft.id = id.into();
                draft.rev = 1;
                (name, axes)
            }
            Change::Edit { name, axes } => {
                if doc.styles.iter().flatten().any(|s| s.id == draft.id && s.rev > draft.rev) {
                    return Err("stale_style".into());
                }
                draft.rev = draft.rev.checked_add(1).ok_or("invalid_style")?;
                (name, axes)
            }
        };
        if !valid_name(name) || axes.keys().any(|axis| !draft.features.contains_key(axis))
            || doc.samples.iter().flatten().any(|s| s.id == draft.id && s.rev == draft.rev)
        {
            return Err("invalid_style".into());
        }
        draft.name.clone_from(name);
        for (axis, point) in &mut draft.features {
            if let Some(value) = axes.get(axis) {
                point.low = *value;
                point.high = *value;
            }
            point.origin = Origin::User;
            point.confidence = 0.0;
            point.observations.clear();
        }
        if !manual(&draft) { return Err("invalid_style".into()); }
        Ok(draft)
    }
}

#[derive(Clone)]
pub(in crate::speech) struct Delta {
    pub role: String,
    pub target: Target,
    pub previous: Option<String>,
    pub selected: String,
    pub frozen: Vec<String>,
}

impl Delta {
    pub(in crate::speech) fn update(&self, doc: &mut Performance, undo: bool) -> Result<(), String> {
        let role = doc.characters.iter_mut().flatten().find(|r| r.id == self.role).ok_or("missing_role")?;
        let selected = Some(self.selected.clone());
        let (before, after) = if undo { (&selected, &self.previous) } else { (&self.previous, &selected) };
        match &self.target {
            Target::Default => {
                if &role.default_style_rev != before { return Err("stale_style".into()); }
                role.default_style_rev.clone_from(after);
            }
            Target::Block { block_id } => {
                let line = doc.bindings.iter_mut().flatten().find(|b| b.block_id == *block_id)
                    .ok_or("missing_binding")?;
                if line.mode == Mode::Off || &line.style_rev != before { return Err("stale_style".into()); }
                line.style_rev.clone_from(after);
            }
            Target::Mood { mood_id, name } => {
                // Mood entries are immutable. Move scene references, never rewrite their history.
                if !valid_name(name) || role.moods.get(mood_id) != self.previous.as_ref()
                    || self.previous.is_none() || (!undo && role.moods.contains_key(name))
                    || (undo && role.moods.get(name) != Some(&self.selected))
                {
                    return Err("mood_conflict".into());
                }
                if !undo { role.moods.insert(name.clone(), self.selected.clone()); }
                let (from, to) = if undo { (name, mood_id) } else { (mood_id, name) };
                let mut used = false;
                for change in doc.scenes.iter_mut().flatten().flat_map(|s| &mut s.changes) {
                    if change.character_id == self.role && change.mood_id.as_ref() == Some(from) {
                        change.mood_id = Some(to.clone());
                        used = true;
                    }
                }
                if !used { return Err("unused_mood".into()); }
            }
        }
        for id in &self.frozen {
            let binding = doc.bindings.iter_mut().flatten().find(|b| b.block_id == *id).ok_or("missing_binding")?;
            if self.previous.is_none() || binding.style_rev.as_ref() != (if undo { self.previous.as_ref() } else { None }) {
                return Err("cannot_preserve".into());
            }
            binding.style_rev = if undo { None } else { self.previous.clone() };
        }
        Ok(())
    }
}

#[derive(Default, Serialize, PartialEq, Debug)]
pub(in crate::speech) struct Scope {
    pub changed: Vec<String>,
    pub skipped: Vec<String>,
    pub protected: Vec<String>,
    pub reasons: BTreeMap<String, String>,
    pub sources: BTreeMap<String, Option<String>>,
    pub languages: BTreeMap<String, Option<crate::performance::types::LanguagePlan>>,
    pub constraints: Vec<String>,
}

pub(in crate::speech) fn scope(
    book: &SpeechProject, proposal: &Proposal, selected: &StyleRevision,
    rows: &[crate::performance::scenes::Row],
) -> Result<(Scope, Delta), String> {
    let doc = book.performance.as_ref().ok_or("missing_performance")?;
    let role = doc.characters.iter().flatten().find(|r| r.id == proposal.character_id).ok_or("missing_role")?;
    let binding = |id: &str| doc.bindings.iter().flatten().find(|b| b.block_id == id);
    let previous = match &proposal.target {
        Target::Default => role.default_style_rev.clone(),
        Target::Mood { mood_id, .. } => Some(role.moods.get(mood_id).ok_or("missing_mood")?.clone()),
        Target::Block { block_id } => {
            book.blocks().find(|b| b.id == *block_id && b.speaker == role.speaker).ok_or("role_mismatch")?;
            binding(block_id).ok_or("missing_binding")?.style_rev.clone()
        }
    };
    let mut delta = Delta {
        role: role.id.clone(), target: proposal.target.clone(), previous,
        selected: format!("{}@{}", selected.id, selected.rev), frozen: Vec::new(),
    };
    let mut scope = Scope::default();
    if delta.previous.as_ref() == Some(&delta.selected) && !matches!(proposal.target, Target::Mood { .. }) {
        scope.constraints.push("unchanged".into());
    }
    let locked_axis = |lock: &String, current: Option<&String>| {
        matches!(lock.as_str(), "style" | "mood") || selected.features.contains_key(lock)
            || current.is_some_and(|key| doc.styles.iter().flatten().any(|s|
                format!("{}@{}", s.id, s.rev) == *key && s.features.contains_key(lock)))
    };
    if role.locks.iter().any(|lock| locked_axis(lock, delta.previous.as_ref())) {
        scope.constraints.push("role_locked".into());
    }
    for block in book.blocks().filter(|b| b.speaker == role.speaker) {
        let id = &block.id;
        if matches!(&proposal.target, Target::Block { block_id } if block_id != id) { continue; }
        let row = rows.iter().find(|r| r.block == *id);
        let mood = row.and_then(|r| r.mood.as_ref());
        let line = binding(id);
        let manual = line.and_then(|b| b.style_rev.as_ref());
        let off = line.is_some_and(|b| b.mode == Mode::Off);
        let current = manual.or_else(|| mood.and_then(|m| role.moods.get(m))).or(role.default_style_rev.as_ref());
        scope.sources.insert(id.clone(), if off { None } else { current.cloned() });
        scope.languages.insert(id.clone(), line.and_then(|b| b.language_plan.clone()));
        let protected = block.pinned.is_some() || block.approved_take.is_some() || block.review == "approved";
        if protected { scope.protected.push(id.clone()); }
        let explicit = matches!(proposal.target, Target::Block { .. });
        let applies = match &proposal.target {
            Target::Default => mood.is_none(),
            Target::Mood { mood_id, .. } => mood == Some(mood_id),
            Target::Block { .. } => true,
        };
        let locked = line.into_iter().flat_map(|b| b.locks.iter().flatten())
            .chain(row.into_iter().flat_map(|r| &r.locks)).chain(&role.locks)
            .any(|lock| locked_axis(lock, current));
        let reason = if !applies { "other_mood" }
            else if off { "disabled" }
            else if manual.is_some() && !explicit { "manual" }
            else if protected { "protected" }
            else if locked { "locked" }
            else if block.hidden || block.text.trim().is_empty() { "hidden_or_empty" }
            else if line.is_none() { "missing_binding" }
            else if block.own_ref.is_some() || block.match_previous.is_some()
                || line.is_some_and(|b| b.sample.is_some()) { "requires_unlink" }
            else if line.is_some_and(|b| b.axes.as_ref().is_some_and(|axes| !axes.is_empty())
                || b.intent.is_some() || b.intensity.is_some()
                || b.pauses.as_ref().is_some_and(|pauses| !pauses.is_empty())) { "manual_controls" }
            else if row.is_some_and(|r| r.conflict || r.step.is_some()) { "scene_conflict" }
            else if line.is_some_and(|b| b.language_plan.is_none()) { "missing_language" }
            else if !line.is_some_and(|b| b.reading.as_ref().is_some_and(|r| r.approved)) { "missing_reading" }
            else {
                scope.changed.push(id.clone());
                continue;
            };
        scope.reasons.insert(id.clone(), reason.into());
        scope.skipped.push(id.clone());
        if applies && (explicit || matches!(proposal.target, Target::Mood { .. }) || (!off && manual.is_none())) {
            if !explicit && delta.previous.is_some() && line.is_some() && !locked
                && matches!(proposal.target, Target::Default)
            {
                delta.frozen.push(id.clone());
            } else {
                scope.constraints.push(format!("{id}:{reason}"));
            }
        }
    }
    Ok((scope, delta))
}
