use super::{capture::Access, AppState, HeaderMap};
use crate::performance::{compile, features, scenes, types::*};
use crate::speech::{acting::{language, raw_take::Reader, style}, api, jobs::acting, project::Block, SpeechPaths, SpeechProject};
use std::collections::{BTreeMap, BTreeSet};
use Status::{Inapplicable, Invalid, Stale};
use crate::speech::{acting::Transition, director, storage};

#[cfg(test)]
#[path = "../acting/transition_tests.rs"]
mod transition_tests;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Confirmations {
    pub language: bool,
    pub reading: bool,
    pub protected: bool,
}

pub(super) struct Preview {
    pub affected: Vec<String>,
    pub required: Confirmations,
    prepared: Option<Prepared>,
}

struct Prepared {
    access: Access,
    calculation: Calculation,
    candidate: Candidate,
}

impl Preview {
    pub(super) fn ready(&self) -> bool {
        self.prepared.is_some()
    }

    pub(super) fn diagnostics(&self) -> Option<(&[String], &[String])> {
        let plan = &self.prepared.as_ref()?.calculation.plan;
        Some((&plan.constraints, &plan.losses))
    }

    pub(super) fn keys(&self) -> Option<&compile::Keys> {
        self.prepared.as_ref().map(|p| &p.calculation.keys)
    }

    pub(super) fn recheck(
        &self, state: &AppState, headers: &HeaderMap, pid: &str, bid: &str, candidate: &Candidate,
    ) -> Result<(), Status> {
        let old = self.prepared.as_ref().ok_or(Inapplicable)?;
        if old.access.target() != (pid, bid) || &old.candidate != candidate {
            return Err(Stale);
        }
        old.access.check_block(state, headers, None).map_err(|_| Stale)?;
        let paths = api::paths(state);
        let prior = &old.calculation;
        prior.inputs.check_plan(&paths, &prior.plan, &prior.rows).map_err(|_| Stale)?;
        let book = acting::read_book(&paths, pid, candidate.expected_revision).map_err(|_| Stale)?;
        let fresh = assemble(state, headers, &old.access, candidate, &book).map_err(|_| Stale)?;
        if fresh.plan != prior.plan || fresh.keys != prior.keys || fresh.rows != prior.rows {
            return Err(Stale);
        }
        old.access.check_block(state, headers, None).map_err(|_| Stale)
    }
}

pub(super) fn preview(
    state: &AppState, headers: &HeaderMap, pid: &str, bid: &str, role: &str,
    candidate: &Candidate, confirmed: &Confirmations,
) -> Result<Preview, Status> {
    if candidate.performance.route != Route::TtsStyle {
        return Err(Inapplicable);
    }
    if candidate.rate.is_some_and(|r| !(0.7..=1.3).contains(&r))
        || candidate.match_previous.is_some() && (candidate.voice.is_some() || candidate.rate.is_some())
        || candidate.performance.seed.as_ref().is_some_and(|s| s.parse::<u64>()
            .map_or(true, |n| n.to_string() != *s || n >= crate::engines::tts_host::SEED_RANGE))
    {
        return Err(Invalid);
    }
    let revision = candidate.expected_revision;
    let access = Access::bind(state, headers, pid.into(), revision, bid.into(), Some(role.into()))
        .map_err(|_| Stale)?;
    access.check_block(state, headers, None).map_err(|_| Stale)?;
    let book = acting::read_book(&api::paths(state), pid, revision).map_err(|_| Stale)?;
    let block = book.blocks().find(|b| b.id == bid && !b.hidden).ok_or(Stale)?;
    let binding = book.performance.iter().flat_map(|doc| doc.bindings.iter().flatten())
        .find(|b| b.block_id == bid).ok_or(Inapplicable)?;
    let required = Confirmations {
        language: !confirmed.language || binding.language_plan.is_none(),
        reading: !confirmed.reading || !binding.reading.as_ref().is_some_and(|r| r.approved),
        protected: !confirmed.protected && (block.pinned.is_some() || block.approved_take.is_some()
            || block.review == "approved"),
    };
    let prepared = if required.language || required.reading || required.protected {
        access.check_block(state, headers, None).map_err(|_| Stale)?;
        None
    } else {
        let calculation = assemble(state, headers, &access, candidate, &book)?;
        Some(Prepared { access, calculation, candidate: candidate.clone() })
    };
    Ok(Preview { affected: vec![bid.into()], required, prepared })
}

fn selection(book: &SpeechProject, binding: &BlockBinding) -> Result<language::Selection, Status> {
    let reading = binding.reading.as_ref().filter(|r| r.approved).ok_or(Inapplicable)?;
    let text = book.reading_revisions.get(&language::key(&reading.selected)).ok_or(Stale)?;
    let focus = match binding.focus.as_deref() {
        None | Some([]) => None,
        Some([focus]) => Some(focus.clone()),
        _ => return Err(Inapplicable),
    };
    Ok(language::Selection {
        original: reading.original.clone(), selected: reading.selected.clone(), text: text.clone(),
        approved: reading.approved, requires_translation: reading.requires_translation,
        language_plan: binding.language_plan.clone().ok_or(Inapplicable)?, language_confirmed: true, focus,
    })
}

fn permitted(
    paths: &SpeechPaths, book: &SpeechProject, block: &Block, choice: &language::Selection,
) -> Result<BTreeSet<u32>, Status> {
    let (dict, indices) = book.reading_dictionary(Some(&paths.repo_root)).map_err(|_| Inapplicable)?;
    let allowed = book.reading_boundaries(&choice.language_plan, &choice.text,
        Some((block, dict.as_ref(), &indices)), true).map_err(|_| Inapplicable)?;
    let end = u32::try_from(choice.text.chars().count()).map_err(|_| Invalid)?;
    Ok((0..=end).filter(|i| allowed(*i)).collect())
}

fn trajectory(
    paths: &SpeechPaths, book: &SpeechProject, bid: &str, revision: u64,
) -> Result<scenes::Preview, Status> {
    let doc = book.performance.as_ref().ok_or(Inapplicable)?;
    let chapter = book.chapters.iter().find(|c| c.blocks.iter().any(|b| b.id == bid)).ok_or(Stale)?;
    let scenes: Vec<_> = doc.scenes.iter().flatten().filter(|s| s.chapter == chapter.id).cloned().collect();
    if scenes.is_empty() { return Ok(scenes::Preview { rows: Vec::new(), cues: Vec::new() }); }
    let mut ids = BTreeSet::new();
    if book.chapters.iter().filter(|c| c.id == chapter.id).count() != 1
        || book.blocks().any(|b| !ids.insert(&b.id))
    {
        return Err(Invalid);
    }
    let roles = doc.characters.as_deref().ok_or(Inapplicable)?;
    let mut blocks = Vec::new();
    let mut project_language = None;
    for (order, block) in chapter.blocks.iter().enumerate() {
        // Keep the original ordinal: a hidden line breaks both ramps and adjacency.
        if block.hidden { continue; }
        let mut matching = roles.iter().filter(|r| r.speaker == block.speaker);
        let role = matching.next().ok_or(Inapplicable)?;
        if matching.next().is_some() { return Err(Invalid); }
        let binding = doc.bindings.iter().flatten().find(|b| b.block_id == block.id).ok_or(Inapplicable)?;
        let choice = selection(book, binding)?;
        if choice.original.id != block.id || choice.original.digest != digest(&block.text)
            || choice.selected.digest != digest(&choice.text)
        {
            return Err(Stale);
        }
        let language = &choice.language_plan;
        language.check_block_language(&book.settings.lang, role.speech_lang.as_deref(), &block.lang)
            .map_err(|_| Stale)?;
        if language.speech_lang.source == LanguageSource::Project {
            project_language = Some(language.speech_lang.clone());
        }
        let permitted = permitted(paths, book, block, &choice)?;
        blocks.push(scenes::Block {
            id: block.id.clone(), chapter: chapter.id.clone(), order: order.try_into().map_err(|_| Invalid)?,
            visible: !block.hidden, role: role.id.clone(), text: choice.text,
            reading: binding.reading.clone().ok_or(Inapplicable)?, language: choice.language_plan, permitted,
            manual: None, tempo: None, carry_from_previous_scene: false, focus: choice.focus, review: None,
        });
    }
    scenes::preview(scenes::ChapterInput {
        id: &chapter.id, revision, roles, project_language: project_language.as_ref(), blocks: &blocks,
    }, &scenes)
}

pub(in crate::speech) struct TransitionPreview {
    access: Access,
    revision: u64,
    before: ScenePlan,
    after: ScenePlan,
    original: scenes::Preview,
    proposed: scenes::Preview,
    pub affected: Vec<String>,
    pub losses: Vec<(String, &'static str)>,
    pub cue: Option<scenes::Cue>,
}

fn editable(book: &SpeechProject, row: &scenes::Row) -> Result<(), Status> {
    let block = book.blocks().find(|b| b.id == row.block && !b.hidden).ok_or(Stale)?;
    let context = acting::context(book, block, std::slice::from_ref(row)).map_err(|_| Stale)?;
    if context.style != row.style.as_ref()
        || context.style.is_some_and(|key| !book.performance.iter().flat_map(|d| d.styles.iter().flatten())
            .any(|style| style.purpose == Purpose::Style && format!("{}@{}", style.id, style.rev) == *key))
    {
        return Err(Inapplicable);
    }
    let binding = context.binding;
    let engine = crate::engines::get(book.engine_of(block)).ok_or(Inapplicable)?;
    let language = &row.language;
    if !std::iter::once(&language.speech_lang).chain(language.segments.iter().map(|s| &s.speech_lang))
        .all(|lang| crate::engines::supports(&engine, &lang.effective))
    {
        return Err(Inapplicable);
    }
    if block.pinned.is_some() || block.approved_take.is_some() || block.review == "approved"
        || binding.mode == Mode::Off || binding.style_rev.is_some()
        || row.locks.iter().chain(binding.locks.iter().flatten()).any(|lock|
            matches!(lock.as_str(), "mood" | "style" | "transition" | "intent" | "action"))
    {
        return Err(Inapplicable);
    }
    Ok(())
}

fn uninterrupted(rows: &[scenes::Row], start: u32, end: u32) -> bool {
    start <= end && end - start == rows.iter().filter(|r| start < r.order && r.order <= end).count() as u32
}

fn check_affected(
    book: &SpeechProject, preview: &scenes::Preview, affected: &[String],
) -> Result<(), Status> {
    for row in &preview.rows {
        if affected.contains(&row.block) {
            editable(book, row)?;
        }
    }
    // Each step can have a different preceding speaker, even within a single ramp.
    for cue in &preview.cues {
        if affected.contains(&cue.current.block) {
            editable(book, &cue.previous)?;
        }
    }
    Ok(())
}

impl Access {
    pub(in crate::speech) fn preview_transition(
        &self, state: &AppState, headers: &HeaderMap, revision: u64, chapter: &str, role: &str,
        edit: Transition<'_>,
    ) -> Result<TransitionPreview, Status> {
        self.check_block(state, headers, None).map_err(|_| Stale)?;
        let (pid, bid) = self.target();
        let paths = api::paths(state);
        let mut book = acting::read_book(&paths, pid, revision).map_err(|_| Stale)?;
        let original = trajectory(&paths, &book, bid, revision)?;
        let row = original.rows.iter().find(|r| r.block == bid && r.chapter == chapter && r.role == role)
            .ok_or(Inapplicable)?;
        editable(&book, row)?;
        let doc = book.performance.as_ref().ok_or(Inapplicable)?;
        let profile = doc.characters.iter().flatten().find(|r| r.id == role).ok_or(Inapplicable)?;
        let before = doc.scenes.iter().flatten().find(|s| s.id == row.scene && s.chapter == chapter)
            .ok_or(Stale)?.clone();
        if before.changes.iter().any(|c| c.block_id == bid) { return Err(Inapplicable); }
        let mut after = before.clone();
        let (mood_id, detail, origin) = match edit {
            Transition::Reset => (None, None, Origin::User),
            Transition::Carry => {
                if before.reset || before.first_block != bid { return Err(Inapplicable); }
                let previous = original.rows.iter().find(|r| r.order + 1 == row.order).ok_or(Inapplicable)?;
                let source = original.rows.iter().rev().find(|r| r.scene == previous.scene && r.role == role)
                    .ok_or(Inapplicable)?;
                editable(&book, source)?;
                if !uninterrupted(&original.rows, source.order, previous.order) {
                    return Err(Inapplicable);
                }
                (Some(source.mood.clone().ok_or(Inapplicable)?), None, Origin::User)
            }
            Transition::Manual(detail, mood) => {
                if let Some(until) = &detail.until_block {
                    let end = original.rows.iter().find(|r| r.scene == row.scene && &r.block == until)
                        .ok_or(Inapplicable)?;
                    if !uninterrupted(&original.rows, row.order, end.order) {
                        return Err(Inapplicable);
                    }
                }
                (Some(mood), Some(detail), Origin::User)
            }
            Transition::Suggest(provider) => {
                let previous = original.rows.iter().find(|r| r.order + 1 == row.order && r.scene == row.scene)
                    .ok_or(Inapplicable)?;
                editable(&book, previous)?;
                if row.step.is_some() || previous.language.speech_lang.effective != row.language.speech_lang.effective
                    || previous.language.profile != row.language.profile || !row.language.segments.is_empty()
                    || !previous.language.segments.is_empty()
                {
                    return Err(Inapplicable);
                }
                let text = |r: &scenes::Row| book.reading_revisions.get(&language::key(&r.reading.selected)).ok_or(Stale);
                let answer = director::suggest_transition(provider, text(previous)?, text(row)?,
                    &row.language.speech_lang.effective, &profile.moods.keys().map(String::as_str).collect::<Vec<_>>())
                    .map_err(|_| Inapplicable)?;
                (Some(answer.mood), Some(SceneTransition {
                    id: crate::speech::project::new_id(), block_id: bid.into(), steps: 1,
                    until_block: Some(bid.into()), action: answer.action, strength: answer.strength, addressee: None,
                }), Origin::Proposed)
            }
        };
        if let Some(detail) = detail {
            if detail.block_id != bid { return Err(Invalid); }
            after.transitions.push(detail.id.clone());
            after.transition_details.get_or_insert_with(Vec::new).push(detail);
        }
        after.changes.push(StateChange {
            block_id: bid.into(), character_id: role.into(), reset: mood_id.is_none(), mood_id, origin,
        });
        let scene = book.performance.iter_mut().flat_map(|d| d.scenes.iter_mut().flatten())
            .find(|s| **s == before).ok_or(Stale)?;
        *scene = after.clone();
        book.validate_performance().map_err(|_| Invalid)?;
        let proposed = trajectory(&paths, &book, bid, revision)?;
        let cue = proposed.cues.iter().find(|c| c.current.block == bid).cloned();
        if origin == Origin::Proposed && cue.is_none() { return Err(Inapplicable); }
        let mut affected = Vec::new();
        let mut losses = Vec::new();
        for (old, new) in original.rows.iter().zip(&proposed.rows) {
            if old == new && new.block != bid { continue; }
            if old.step.is_some() && old.step != new.step {
                losses.push((new.block.clone(), "transition"));
            }
            if old.mood.is_some() && old.mood != new.mood {
                losses.push((new.block.clone(), "mood"));
            }
            affected.push(new.block.clone());
        }
        check_affected(&book, &original, &affected)?;
        check_affected(&book, &proposed, &affected)?;
        self.check_block(state, headers, None).map_err(|_| Stale)?;
        Ok(TransitionPreview { access: self.clone(), revision, before, after, original, proposed, affected, losses, cue })
    }
}

pub(in crate::speech) struct AppliedTransition(TransitionPreview);

impl AppliedTransition {
    pub(in crate::speech) fn undo(&self, state: &AppState, headers: &HeaderMap) -> Result<(), String> {
        self.0.publish(state, headers, true)
    }
}

impl TransitionPreview {
    pub(in crate::speech) fn apply(self, state: &AppState, headers: &HeaderMap) -> Result<AppliedTransition, String> {
        self.publish(state, headers, false)?;
        Ok(AppliedTransition(self))
    }

    fn publish(&self, state: &AppState, headers: &HeaderMap, undo: bool) -> Result<(), String> {
        let (pid, bid) = self.access.target();
        let revision = self.revision + u64::from(undo);
        let paths = api::paths(state);
        self.access.verify(state, headers)?;
        crate::app::with_exact_project_revision(revision, || storage::try_edit(&state.workspace, pid, |book| {
            if crate::app::project_revision_at(&state.workspace.join(pid))? != revision {
                return Err(crate::app::PROJECT_CHANGED.into());
            }
            let (from, to, expected, result) = if undo {
                (&self.after, &self.before, &self.proposed, &self.original)
            } else {
                (&self.before, &self.after, &self.original, &self.proposed)
            };
            let check = |book: &SpeechProject, preview: &scenes::Preview| {
                let current = trajectory(&paths, book, bid, self.revision).map_err(|_| "invalid trajectory")?;
                if current != *preview { return Err("stale trajectory"); }
                check_affected(book, &current, &self.affected).map_err(|_| "protected transition")?;
                if preview == &self.proposed {
                    if let Some(cue) = &self.cue {
                        current.check_cue(cue).map_err(|_| "stale cue")?;
                    }
                }
                Ok(())
            };
            check(book, expected)?;
            let scene = book.performance.iter_mut().flat_map(|d| d.scenes.iter_mut().flatten())
                .find(|s| *s == from).ok_or("stale scene")?;
            *scene = to.clone();
            book.validate_performance()?;
            check(book, result)?;
            self.access.verify(state, headers)
        }))
    }
}

struct Calculation {
    inputs: acting::Inputs,
    rows: Vec<scenes::Row>,
    plan: PerformancePlan,
    keys: compile::Keys,
}

fn assemble(
    state: &AppState, headers: &HeaderMap, access: &Access, candidate: &Candidate, book: &SpeechProject,
) -> Result<Calculation, Status> {
    let (pid, bid) = access.target();
    let paths = api::paths(state);
    let doc = book.performance.as_ref().ok_or(Inapplicable)?;
    if doc.plans.iter().flatten().any(|p| p.id == candidate.performance.plan_id) {
        return Err(Stale);
    }
    let block = book.blocks().find(|b| b.id == bid && !b.hidden).ok_or(Stale)?;
    let rows = trajectory(&paths, book, bid, candidate.expected_revision)?.rows;
    let context = acting::context(book, block, &rows).map_err(|_| Stale)?;
    let binding = context.binding;
    let choice = selection(book, binding)?;
    // The preparation adapter can load RUAccent. No inference is allowed in a preview.
    if book.settings.auto_stress && crate::engines::stress::installed(&paths.repo_root) {
        return Err(Inapplicable);
    }
    let reading = choice.prepare(&paths, book, block)?;
    if binding.reading.as_ref() != Some(&reading.reading) {
        return Err(Stale);
    }
    let permitted = permitted(&paths, book, block, &choice)?;
    let inputs = acting::Inputs::preview(&paths, pid, bid, candidate, reading, &rows, book)
        .map_err(|_| Inapplicable)?;
    let snapshot = &inputs.snapshot;
    let mapped = inputs.mapped();
    let engine = crate::engines::get(&inputs.engine).ok_or(Inapplicable)?;
    let mut languages = BTreeMap::new();
    let language = &snapshot.language_plan;
    for lang in std::iter::once(&language.speech_lang).chain(language.segments.iter().map(|s| &s.speech_lang)) {
        if !crate::engines::supports(&engine, &lang.effective) {
            return Err(Inapplicable);
        }
        languages.insert(lang.effective.as_str(), compile::LanguageSupport {
            axes: BTreeSet::new(), tone: style::tone(&lang.effective),
        });
    }
    let accepted: Vec<_> = rows.iter().filter(|r| r.block == bid).cloned().collect();
    let locks: BTreeSet<_> = context.role.locks.iter().chain(binding.locks.iter().flatten())
        .map(String::as_str).collect();
    if candidate.rate.is_some_and(|r| r != 1.0) && (locks.contains("pace")
        || accepted.iter().any(|row| row.locks.iter().any(|lock| lock == "pace")))
    {
        return Err(Inapplicable);
    }
    let mut targets = BTreeMap::new();
    let mut sample = None;
    if let Some(key) = context.style {
        let revision = doc.styles.iter().flatten().find(|s| format!("{}@{}", s.id, s.rev) == *key).ok_or(Stale)?;
        let source = doc.samples.iter().flatten().find(|s| s.id == revision.id && s.rev == revision.rev)
            .ok_or(Inapplicable)?;
        if !source.consent || source.purpose != Purpose::Style || revision.purpose != Purpose::Style
            || revision.analyzer_version != features::VERSION || revision.sample_lang != source.sample_lang
        {
            return Err(Inapplicable);
        }
        let observation = style::observation(pid, source).map_err(|_| Stale)?;
        match (source.storage, source.availability) {
            (Storage::Project, Availability::Available) => {
                let reader = Reader { state, headers, access, cancelled: &|| false };
                let native = reader.private(source).map_err(|_| Stale)?;
                let pitch = revision.features.contains_key("span_st") || revision.features.contains_key("final_st_per_s");
                let report = style::measure(native, &observation, style::sample_tone(source), pitch, || false)
                    .map_err(|_| Inapplicable)?;
                if report.features != revision.features { return Err(Stale); }
            }
            (Storage::Parameters, Availability::Detached) => {}
            _ => return Err(Inapplicable),
        }
        for (name, point) in &revision.features {
            if point.observations.as_slice() != [observation.as_str()] || point.origin != Origin::Measured
                || point.low != point.high || !(0.0..=1.0).contains(&point.confidence)
            {
                return Err(Stale);
            }
            targets.insert(name.clone(), point.low);
        }
        sample = Some(source);
    }
    if binding.sample.as_ref().is_some_and(|s| sample.is_none_or(|current| current.id != s.id || current.purpose != s.purpose))
        || binding.axes.as_ref().is_some_and(|axes| !axes.is_empty()) || binding.intent.is_some()
        || binding.pauses.as_ref().is_some_and(|pauses| !pauses.is_empty()) || binding.intensity.is_some()
    {
        return Err(Inapplicable);
    }
    let plan = compile::compile(&compile::Input {
        id: &candidate.performance.plan_id, snapshot, original_key: &snapshot.original_key,
        proposed_key: &snapshot.proposed_key, route: candidate.performance.route,
        projection: compile::Projection {
            reading: &snapshot.reading, language, map: &mapped.map, source: &mapped.source,
            normalized: &mapped.normalized, stressed: &mapped.stressed, engine_text: &mapped.engine_text,
            permitted: &permitted,
        },
        engine: &inputs.engine, adapter_version: &inputs.adapter_version, voice_id: &inputs.voice_id,
        voice_kind: inputs.voice_kind, voice_fingerprint: &snapshot.voice_fingerprint,
        reference: inputs.policy.as_ref(), sample, review: None, conversion: None, converter: None,
        languages, accepted_rows: &accepted, focus: choice.focus.as_ref(), locks,
        controls: Vec::new(), report: None, targets,
    })?;
    plan.check_current_binding(binding).map_err(|_| Stale)?;
    let keys = sound_keys(&plan, &inputs.render_base, &inputs.artifacts, inputs.seed, candidate.rate)?;
    inputs.check_plan(&paths, &plan, &rows)?;
    access.check_block(state, headers, None).map_err(|_| Stale)?;
    Ok(Calculation { inputs, rows, plan, keys })
}

fn sound_keys(
    plan: &PerformancePlan, base: &str, versions: &BTreeMap<String, String>, seed: u64, rate: Option<f64>,
) -> Result<compile::Keys, Status> {
    compile::keys(plan, base, Some(&compile::Applied {
        artifacts: versions.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect(),
        audio: BTreeMap::new(), seed: Some(seed), fit_multiplier: rate.filter(|r| *r != 1.0),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::{self, acting_api::capture, project};
    use serde_json::{json, Value};
    use std::fs;

    #[test]
    fn diagnostic_target_never_changes_sound_but_rate_and_seed_do() {
        let example: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
        let mut plan: PerformancePlan = serde_json::from_value(example["plans"][0].clone()).unwrap();
        plan.route = Route::TtsStyle;
        plan.conversion = None;
        let versions = BTreeMap::from([("model".into(), digest("weights"))]);
        let keys = |plan: &PerformancePlan, seed, rate| sound_keys(plan, "current", &versions, seed, rate).unwrap();
        let baseline = keys(&plan, 9, None);
        assert_eq!(baseline, keys(&plan, 9, Some(1.0)));
        plan.targets.insert("diagnostic".into(), 0.5);
        let compared = keys(&plan, 9, None);
        assert_eq!(baseline.render_key, compared.render_key);
        assert_ne!(baseline.target_key, compared.target_key);
        assert_ne!(baseline.render_key, keys(&plan, 9, Some(1.1)).render_key);
        assert_ne!(baseline.render_key, keys(&plan, 10, None).render_key);
    }

    #[tokio::test]
    async fn separate_confirmations_do_not_authorize_a_render_or_change_the_book() {
        crate::app::RequestContext::new("window:main".into(), None).run(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            fs::create_dir(&workspace).unwrap();
            fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
            let state = AppState::new(root.path());
            let mut book = project::from_text("book", "Hello", "A");
            book.settings.auto_stress = false;
            book.settings.engine = "higgs".into();
            book.settings.lang = "en".into();
            let block = book.chapters[0].blocks[0].clone();
            book.performance = Some(serde_json::from_value(json!({
                "schema":1, "characters":[{"id":"reader","speaker":block.speaker,"traits":[],
                    "moods":{},"locks":[],"overrides":{},"calibrations":[]}]
            })).unwrap());
            let example: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
            let mut language = example["plans"][0]["snapshot"]["languagePlan"].clone();
            language["segments"] = json!([]);
            let mut language: LanguagePlan = serde_json::from_value(language).unwrap();
            language.speech_lang = Language {
                source: LanguageSource::Block, selected: "en".into(), effective: "en".into(),
                engine_code: None, pronunciation: None,
            };
            language.text_lang = language.speech_lang.clone();
            language.source_lang = language.speech_lang.clone();
            let revision = TextRevision { id: block.id.clone(), rev: 1, digest: digest(&block.text) };
            let choice = language::Selection {
                original: revision.clone(), selected: revision, approved: true, requires_translation: false,
                text: block.text.clone(), language_plan: language, language_confirmed: true, focus: None,
            };
            let reading = choice.prepare(&api::paths(&state), &book, &block).unwrap().reading;
            book.replace_reading(&block, Some((&reading, &choice.language_plan, &choice.text))).unwrap();
            speech::save(&workspace, "book", &book).unwrap();
            let file = speech::project_path(&workspace, "book");
            let before = fs::read(&file).unwrap();
            let contents = || fs::read_dir(workspace.join("book")).unwrap()
                .map(|entry| entry.unwrap().file_name()).collect::<BTreeSet<_>>();
            let files = contents();
            let mut headers = HeaderMap::new();
            headers.insert("x-speech-window", "main".parse().unwrap());
            headers.insert("x-acting-editor", "editor".parse().unwrap());
            capture::open_test(&state, &mut headers);
            let candidate = Candidate {
                request_id: "request".into(), expected_revision: 1,
                performance: CandidatePerformance {
                    plan_id: "intent".into(), route: Route::TtsStyle, variant: "test".into(), seed: None, budget: 1,
                },
                match_previous: None, voice: None, rate: None, check: None,
            };
            let inspect = |headers: &HeaderMap, language, reading| preview(
                &state, headers, "book", &block.id, "reader", &candidate,
                &Confirmations { language, reading, protected: false },
            );
            for (language, reading) in [(true, false), (false, true)] {
                let result = inspect(&headers, language, reading).unwrap();
                assert!(!result.ready());
                assert_eq!(result.affected, vec![block.id.clone()]);
                assert_eq!(result.required.language, !language);
                assert_eq!(result.required.reading, !reading);
                assert_eq!(result.recheck(&state, &headers, "book", &block.id, &candidate), Err(Inapplicable));
            }
            assert!(matches!(inspect(&headers, true, true), Err(Inapplicable)));
            headers.insert("x-acting-editor", "other".parse().unwrap());
            assert!(matches!(inspect(&headers, false, true), Err(Stale)));
            assert_eq!(fs::read(file).unwrap(), before);
            assert_eq!(contents(), files);
        }).await;
    }
}
