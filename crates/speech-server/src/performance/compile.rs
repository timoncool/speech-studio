//! Server-side inputs only. The ordinary render identity is never the selected legacy key.
use super::{features::{self, StyleReport, Tone}, scenes::Row, types::*};
use std::collections::{BTreeMap, BTreeSet};
use Status::{Inapplicable, Invalid, Stale};

pub(crate) struct Projection<'a> {
    pub reading: &'a Reading,
    pub language: &'a LanguagePlan,
    pub map: &'a RangeMap,
    pub source: &'a str,
    pub normalized: &'a str,
    pub stressed: &'a str,
    pub engine_text: &'a str,
    pub permitted: &'a BTreeSet<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Scope {
    Project,
    Role,
    Scene,
    Block,
    Selection,
}

pub(crate) struct Control<'a> {
    pub scope: Scope,
    pub axis: &'a str,
    /// Exact adapter instruction at the resolved strength, not user text.
    pub command: &'a str,
    pub strength: f64,
    pub required: bool,
    pub observation: Option<&'a str>,
}

pub(crate) struct LanguageSupport<'a> {
    pub axes: BTreeSet<&'a str>,
    pub tone: Tone,
}

pub(crate) struct Converter<'a> {
    pub engine: &'a str,
    pub approved_local_available: bool,
    pub confirmed_full_line: &'a AudioSlice,
    pub input_frames: u32,
    pub library_frames: u32,
    pub graph_version: &'a str,
    pub preparation_version: &'a str,
    pub postprocess_version: &'a str,
    pub library_audio: &'a AudioSlice,
    pub voice_rev: u32,
    pub target_consent: bool,
}

pub(crate) struct Input<'a> {
    pub id: &'a str,
    pub snapshot: &'a JobSnapshot,
    pub original_key: &'a str,
    pub proposed_key: &'a str,
    pub projection: Projection<'a>,
    pub route: Route,
    pub engine: &'a str,
    pub adapter_version: &'a str,
    pub voice_id: &'a str,
    pub voice_kind: VoiceKind,
    pub voice_fingerprint: &'a str,
    pub reference: Option<&'a ReferencePolicy>,
    pub sample: Option<&'a PerformanceSample>,
    pub review: Option<(&'a LineReviewContext, &'a LineReviewEvidence)>,
    pub conversion: Option<&'a Conversion>,
    pub converter: Option<Converter<'a>>,
    /// Effective support for this exact route, engine and target voice.
    pub languages: BTreeMap<&'a str, LanguageSupport<'a>>,
    pub accepted_rows: &'a [Row],
    pub focus: Option<&'a Focus>,
    pub locks: BTreeSet<&'a str>,
    pub controls: Vec<Control<'a>>,
    pub report: Option<&'a StyleReport>,
    pub targets: BTreeMap<String, f64>,
}

fn check_line(input: &Input<'_>) -> Result<(), Status> {
    let s = input.snapshot;
    let sample = input.sample.ok_or(Inapplicable)?;
    let transcript = sample.transcript.as_ref().ok_or(Inapplicable)?;
    if !sample.consent || sample.availability != Availability::Available
        || !transcript.confirmed || transcript.text.trim().is_empty()
        || sample.segments.iter().any(|part| !part.confirmed)
    {
        return Err(Inapplicable);
    }
    let (context, evidence) = input.review.ok_or(Inapplicable)?;
    evidence.revalidate(context)?;
    if context.project_id != s.project_id || context.block_id != s.block_id
        || context.sample_id != sample.id || context.sample_rev != sample.rev
        || context.audio != sample.audio || context.transcript_rev != transcript.rev
        || context.transcript_digest != digest(&transcript.text)
        || context.original != s.reading.original || context.selected != s.reading.selected
        || context.prepared_digest != s.reading.prepared_digest
        || context.language_plan_digest != line_language_plan_digest(&s.language_plan)?
    {
        return Err(Stale);
    }
    if input.focus.is_some_and(|focus| !evidence.contains_focus(focus)) {
        return Err(Inapplicable);
    }
    Ok(())
}

fn check_conversion(input: &Input<'_>) -> Result<(), Status> {
    let vc = input.conversion.ok_or(Invalid)?;
    let converter = input.converter.as_ref().ok_or(Inapplicable)?;
    if !converter.approved_local_available || !converter.target_consent
        || input.voice_kind != VoiceKind::Clone || input.focus.is_some()
        || !input.controls.is_empty() || input.snapshot.transition.style_source.is_some()
        || input.sample.is_some_and(|s| s.storage == Storage::Parameters)
    {
        return Err(Inapplicable);
    }
    if vc.input.to > converter.input_frames || vc.target.to > converter.library_frames {
        return Err(Invalid);
    }
    if converter.engine != input.engine || converter.confirmed_full_line != &vc.input
        || converter.library_audio != &vc.target || converter.voice_rev != vc.voice_rev
        || converter.graph_version != vc.graph_version
        || converter.preparation_version != vc.preparation_version
        || converter.postprocess_version != vc.postprocess_version
    {
        return Err(Stale);
    }
    Ok(())
}

fn missing(report: Option<&StyleReport>, key: &str, tonal: bool) -> Result<Option<features::Missing>, Status> {
    use features::Missing;
    let pitch = matches!(key, "span_st" | "final_st_per_s");
    if pitch && tonal {
        return Ok(Some(Missing::LexicalTone));
    }
    let Some(report) = report else { return Ok(Some(Missing::Unverified)) };
    if report.version != features::VERSION {
        return Err(Stale);
    }
    if pitch {
        if report.pitch_missing.is_some() {
            return Ok(report.pitch_missing);
        }
        if report.tone != Tone::NonTonal {
            return Ok(Some(Missing::LexicalTone));
        }
    }
    if let Some(reason) = report.unavailable.get(key) {
        return Ok(Some(*reason));
    }
    let Some(point) = report.features.get(key) else { return Ok(Some(Missing::Insufficient)) };
    if point.origin != Origin::Measured || !point.low.is_finite() || point.low != point.high
        || !(0.0..=1.0).contains(&point.confidence) || point.observations.is_empty()
        || point.observations.iter().any(|id| id.trim().is_empty())
    {
        return Err(Invalid);
    }
    Ok(None)
}

pub(crate) fn compile(input: &Input<'_>) -> Result<PerformancePlan, Status> {
    let s = input.snapshot;
    let p = &input.projection;
    if s.original_key != input.original_key || s.proposed_key != input.proposed_key
        || s.voice_fingerprint != input.voice_fingerprint || &s.reading != p.reading
        || &s.language_plan != p.language || s.map_version != p.map.version
    {
        return Err(Stale);
    }
    if p.engine_text.trim().is_empty() || input.targets.iter().any(|(k, v)| k.trim().is_empty() || !v.is_finite()) {
        return Err(Invalid);
    }
    p.language.check(p.source, p.reading, &|i| p.permitted.contains(&i))?;
    p.map.sn.check(p.source, p.normalized)?;
    p.map.nu.check(p.normalized, p.stressed)?;
    p.map.ue.check(p.stressed, p.engine_text)?;
    let focus = input.focus.map(|f| {
        if !p.permitted.contains(&f.from) || !p.permitted.contains(&f.to) {
            return Err(Inapplicable);
        }
        p.map.project(p.source, p.normalized, p.stressed, p.engine_text, f)
    }).transpose()?;
    let mut support = Vec::new();
    let mut boundaries = vec![0];
    for segment in &p.language.segments {
        boundaries.extend([segment.from, segment.to]);
    }
    boundaries.push(u32::try_from(p.source.chars().count()).map_err(|_| Invalid)?);
    boundaries.dedup();
    for range in boundaries.windows(2) {
        let lang = p.language.speech_at(range[0]);
        if lang.source == LanguageSource::Unknown || lang.effective.trim().is_empty()
            || lang.effective.eq_ignore_ascii_case("auto") || lang.effective.eq_ignore_ascii_case("und")
        {
            return Err(Inapplicable);
        }
        let capability = input.languages.get(lang.effective.as_str()).ok_or(Inapplicable)?;
        let selected = input.focus.is_some_and(|f| range[0] < f.to && f.from < range[1]);
        support.push((capability, selected));
    }
    let mut plan = PerformancePlan {
        schema: Version, id: input.id.into(), route: input.route, snapshot: s.clone(),
        engine: input.engine.into(), voice_id: input.voice_id.into(), voice_kind: input.voice_kind,
        adapter_version: input.adapter_version.into(), reference_policy: input.reference.cloned(),
        range_map: p.map.clone(), conversion: input.conversion.cloned(),
        sample: input.sample.map(|sample| SampleRef { id: sample.id.clone(), purpose: sample.purpose }),
        commands: Vec::new(), targets: input.targets.clone(), constraints: Vec::new(),
        losses: Vec::new(), provenance: BTreeMap::new(),
    };
    plan.check(input.sample)?;
    match input.route {
        Route::TtsStyle => {
            if input.review.is_some() || input.sample.is_some_and(|sample| !sample.consent) {
                return Err(Inapplicable);
            }
        }
        Route::TtsLine => check_line(input)?,
        Route::VoiceConversion => {
            check_line(input)?;
            check_conversion(input)?;
        }
    }
    let mut locks = input.locks.clone();
    match input.accepted_rows {
        [] => {}
        [row] => {
            if row.block != s.block_id || row.reading != s.reading || row.language != s.language_plan {
                return Err(Stale);
            }
            if row.conflict {
                return Err(Inapplicable);
            }
            locks.extend(row.locks.iter().map(String::as_str));
        }
        _ => return Err(Invalid),
    }
    plan.constraints.extend(locks.iter().map(|axis| format!("locked:{axis}")));
    let mut ordered = BTreeMap::new();
    for control in &input.controls {
        if control.axis.trim().is_empty() || control.command.trim().is_empty()
            || !(0.0..=1.0).contains(&control.strength)
            || control.scope == Scope::Selection && focus.is_none()
            || control.scope == Scope::Scene && input.accepted_rows.is_empty()
            || ordered.insert((control.axis, control.scope), control).is_some()
        {
            return Err(Invalid);
        }
    }
    let mut seen = BTreeSet::new();
    for ((axis, scope), control) in ordered.into_iter().rev() {
        let mut applicable = support.iter()
            .filter(|(_, selected)| scope != Scope::Selection || *selected)
            .map(|(language, _)| *language);
        let tonal = applicable.clone().any(|language| language.tone != Tone::NonTonal);
        let reason = if !seen.insert(axis) {
            Some("overridden".to_string())
        } else if control.strength == 0.0 {
            Some("zero_strength".into())
        } else if locks.contains(axis) {
            Some("locked".into())
        } else if applicable.any(|language| !language.axes.contains(axis)) {
            Some("unsupported".into())
        } else if let Some(key) = control.observation {
            missing(input.report, key, tonal)?.map(|why| format!("{key}:{why:?}"))
        } else {
            None
        };
        if let Some(reason) = reason {
            if control.required && control.strength != 0.0 {
                return Err(Inapplicable);
            }
            plan.losses.push(format!("{axis}:{scope:?}:{reason}"));
            continue;
        }
        let origin = match (scope, focus) {
            (Scope::Selection, Some([a, b])) => format!("Selection:{a}:{b}"),
            _ => format!("{scope:?}"),
        };
        plan.provenance.insert(axis.into(), origin);
        if plan.commands.iter().any(|command| command == control.command) {
            return Err(Invalid);
        }
        plan.commands.push(control.command.into());
    }
    plan.commands.reverse();
    plan.losses.sort();
    // Enforce the wire invariants even for values constructed directly by the server.
    let bytes = serde_json::to_vec(&plan).map_err(|_| Invalid)?;
    serde_json::from_slice::<PerformancePlan>(&bytes).map_err(|_| Invalid)?;
    Ok(plan)
}

pub(crate) struct Applied<'a> {
    /// Only dependencies actually used beyond the ordinary render base.
    pub artifacts: BTreeMap<&'a str, &'a str>,
    pub audio: BTreeMap<&'a str, &'a AudioSlice>,
    pub seed: Option<u64>,
    pub fit_multiplier: Option<f64>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Keys {
    pub render_key: String,
    pub target_key: String,
}

/// SOURCE supplies KeyIdentity.render for the proposed base, never selected().
pub(crate) fn keys(plan: &PerformancePlan, base: &str, applied: Option<&Applied<'_>>) -> Result<Keys, Status> {
    if base.trim().is_empty() || plan.targets.values().any(|value| !value.is_finite()) {
        return Err(Invalid);
    }
    let target_key = digest(&serde_json::to_string(&("targets-v1", &plan.targets)).map_err(|_| Invalid)?);
    let Some(actual) = applied else {
        if !plan.commands.is_empty() || plan.conversion.is_some() || plan.reference_policy.is_some() {
            return Err(Inapplicable);
        }
        return Ok(Keys { render_key: base.into(), target_key });
    };
    if actual.fit_multiplier.is_some_and(|m| !m.is_finite() || m <= 0.0)
        || actual.artifacts.iter().any(|(k, v)| k.trim().is_empty() || v.trim().is_empty())
        || actual.audio.iter().any(|(k, a)| k.trim().is_empty() || a.from >= a.to || a.sample_rate == 0)
    {
        return Err(Invalid);
    }
    let recipe = if let Some(vc) = &plan.conversion {
        if actual.seed.is_some() || !actual.audio.is_empty() {
            return Err(Inapplicable);
        }
        serde_json::to_string(&(
            "conversion-v1", &plan.engine, &plan.adapter_version, &vc.input, vc.sample_rev,
            &vc.target, vc.voice_rev, &vc.graph_version, &vc.preparation_version,
            &vc.postprocess_version, &actual.artifacts, actual.fit_multiplier,
        ))
    } else {
        let policy = plan.reference_policy.as_ref().map(|r| (r.effective, &r.audio, &r.transcript_hash));
        if actual.audio.values().any(|a| plan.reference_policy.as_ref().is_some_and(|r| &r.audio == *a)) {
            return Err(Invalid);
        }
        let selections: BTreeMap<_, _> = plan.provenance.iter()
            .filter_map(|(axis, origin)| origin.strip_prefix("Selection:").map(|span| (axis, span)))
            .collect();
        serde_json::to_string(&(
            "tts-v1", base, &plan.engine, &plan.adapter_version, &plan.snapshot.voice_fingerprint,
            &plan.range_map.ue.dst_hash, &plan.commands, selections, policy,
            &actual.artifacts, &actual.audio, actual.seed.map(|n| n.to_string()), actual.fit_multiplier,
        ))
    }.map_err(|_| Invalid)?;
    Ok(Keys { render_key: digest(&recipe), target_key })
}

#[cfg(test)]
#[path = "compile_tests.rs"]
mod tests;
