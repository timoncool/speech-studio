use super::{capture::Access, lease::Ticket, AppState, Expected, HeaderMap};
use super::reference_review;
use crate::app;
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use uuid::Uuid;
use crate::performance::{compile, features, scenes, types::*};
use crate::speech::{acting::{language, raw_take::Reader, style}, api, jobs::acting, project::{Block, SpeechProject}, SpeechPaths};
use std::collections::{BTreeMap, BTreeSet};
use Status::{Inapplicable, Invalid, Stale};
use crate::speech::{acting::Transition, director, storage};

mod role_binding {
    include!("plans/role_binding.rs");
}

#[cfg(test)]
#[path = "../acting/transition_tests.rs"]
mod transition_tests;

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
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

pub(super) struct Recipe {
    reference: Option<Arc<reference_review::Review>>,
    pub candidate: Candidate,
    pub plan: PerformancePlan,
    pub keys: compile::Keys,
    artifacts: BTreeMap<String, String>,
}

impl Recipe {
    pub(super) fn current(
        &self, state: &AppState, headers: &HeaderMap, access: &Access, book: &SpeechProject, revision: u64,
    ) -> Result<(), Status> {
        let (pid, bid) = access.target();
        let paths = api::paths(state);
        let block = book.blocks().find(|b| b.id == bid && !b.hidden).ok_or(Stale)?;
        let rows = trajectory(&paths, book, bid, revision)?.rows;
        let context = acting::context(book, block, &rows).map_err(|_| Stale)?;
        let choice = selection(book, context.binding)?;
        if book.settings.auto_stress && crate::engines::stress::installed(&paths.repo_root) {
            return Err(Inapplicable);
        }
        if let Some(key) = context.style {
            let doc = book.performance.as_ref().ok_or(Stale)?;
            style_inputs(state, headers, access, doc, style::revision(doc, key).map_err(|_| Stale)?)?;
        }
        let reading = choice.prepare(&paths, book, block)?;
        // Publication adds a take and advances the revision, so the original whole-book
        // snapshot cannot be used to verify external inputs after the job finishes.
        let mut candidate = self.candidate.clone();
        candidate.expected_revision = revision;
        let fresh = match &self.reference {
            Some(review) => review.inputs(state, pid, &candidate, reading, &rows, book),
            None => acting::Inputs::preview(&paths, pid, bid, &candidate, reading, &rows, book),
        }.map_err(|_| Stale)?;
        let old = &self.plan.snapshot;
        if fresh.snapshot.dictionary_hash != old.dictionary_hash
            || fresh.snapshot.voice_fingerprint != old.voice_fingerprint
            || fresh.snapshot.references != old.references || fresh.snapshot.reading != old.reading
            || fresh.snapshot.language_plan != old.language_plan || fresh.snapshot.selected != old.selected
            || fresh.artifacts != self.artifacts || fresh.adapter_version != self.plan.adapter_version
        {
            return Err(Stale);
        }
        Ok(())
    }
}

impl Preview {
    pub(super) fn render(
        self, state: &AppState, headers: &HeaderMap, losses: &[String],
    ) -> Result<(Recipe, acting::Ticket), String> {
        let prepared = self.prepared.as_ref().ok_or("incomplete plan")?;
        let (pid, bid) = prepared.access.target();
        self.recheck(state, headers, pid, bid, &prepared.candidate).map_err(|_| "stale plan")?;
        let Prepared { access, calculation, candidate } = self.prepared.ok_or("incomplete plan")?;
        let Calculation { inputs, rows, plan, keys, reference } = calculation;
        let recipe = Recipe {
            reference,
            candidate, plan: plan.clone(), artifacts: inputs.artifacts.clone(),
            keys: compile::Keys { render_key: keys.render_key.clone(), target_key: keys.target_key.clone() },
        };
        let ticket = inputs.ticket(state.clone(), headers.clone(), access, plan, rows, keys, losses)?;
        if let Some(reference) = &recipe.reference {
            state.acting_leases.references.consume(headers, &recipe.plan.snapshot.project_id, reference)?;
        }
        Ok((recipe, ticket))
    }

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
        if fresh.plan != prior.plan || fresh.keys != prior.keys || fresh.rows != prior.rows
            || !match (&fresh.reference, &prior.reference) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        {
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StyleRequest {
    request_id: String,
    expected_revision: u64,
    action: StyleAction,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum StyleAction {
    List,
    CreateRole { block_id: String, speaker: String, confirmed: bool },
    Scene(SceneRequest),
    Preview(style::Proposal),
    Apply { plan_id: String, confirmed: bool, changed: Vec<String>, losses: Vec<String> },
    Undo { undo_operation: String, confirmed: bool },
}

#[derive(Clone)]
struct Pending {
    pid: String,
    revision: u64,
    id: String,
    proposal: style::Proposal,
    document: String,
    proof: Vec<String>,
    changed: Vec<String>,
    losses: Vec<String>,
}

#[derive(Clone)]
struct Undo {
    id: String,
    revision: u64,
    document: String,
    delta: style::Delta,
}

#[derive(Default)]
struct History {
    style_requests: BTreeMap<Uuid, Uuid>,
    transitions: BTreeMap<Uuid, (String, SceneTarget, TransitionPreview)>,
    scene_undo: BTreeMap<String, (String, SceneTarget, AppliedTransition)>,
    scene_requests: BTreeMap<Uuid, Uuid>,
    pending: BTreeMap<Uuid, Pending>,
    undo: BTreeMap<String, Undo>,
    replies: BTreeMap<(Uuid, Uuid), Value>,
}

#[derive(Clone, Default)]
pub(super) struct StyleHistory(Arc<Mutex<History>>);

impl StyleHistory {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, History>, String> {
        self.0.lock().map_err(|_| "acting_unavailable".into())
    }

    pub(super) fn forget(&self, nonce: Uuid) -> Result<(), Response> {
        let mut history = self.lock().map_err(|_| super::denied())?;
        history.pending.remove(&nonce);
        history.style_requests.remove(&nonce);
        history.transitions.remove(&nonce);
        history.scene_requests.remove(&nonce);
        history.replies.retain(|(session, _), _| *session != nonce);
        Ok(())
    }
}

fn fingerprint(value: &impl serde::Serialize) -> Result<String, String> {
    Ok(digest(&serde_json::to_string(value).map_err(|e| e.to_string())?))
}

fn style_rows(paths: &SpeechPaths, book: &SpeechProject, revision: u64, role: &str, target: &style::Target)
    -> Result<Vec<scenes::Row>, String>
{
    let speaker = &book.performance.iter().flat_map(|d| d.characters.iter().flatten())
        .find(|r| r.id == role).ok_or("missing_role")?.speaker;
    if let style::Target::Block { block_id } = target {
        if !book.blocks().any(|b| b.id == *block_id && b.speaker == *speaker) {
            return Err("role_mismatch".into());
        }
        return trajectory(paths, book, block_id, revision).map(|scene| scene.rows)
            .map_err(|_| "invalid_trajectory".into());
    }
    let mut rows = Vec::new();
    for chapter in &book.chapters {
        if let Some(block) = chapter.blocks.iter().find(|b| b.speaker == *speaker) {
            rows.extend(trajectory(paths, book, &block.id, revision).map_err(|_| "invalid_trajectory")?.rows);
        }
    }
    Ok(rows)
}

struct Review {
    pending: Pending,
    delta: style::Delta,
    draft: StyleRevision,
    scope: style::Scope,
    diagnostics: BTreeMap<String, Value>,
    plans: BTreeMap<String, PerformancePlan>,
}

fn review_style(
    state: &AppState, headers: &HeaderMap, pid: &str, revision: u64, id: String, proposal: style::Proposal,
) -> Result<Review, String> {
    let paths = api::paths(state);
    let book = acting::read_book(&paths, pid, revision).map_err(|_| app::PROJECT_CHANGED)?;
    book.validate_performance_pid(pid)?;
    let doc = book.performance.as_ref().ok_or("missing_performance")?;
    let role = doc.characters.iter().flatten().find(|r| r.id == proposal.character_id).ok_or("missing_role")?;
    let anchor = book.blocks().find(|b| b.speaker == role.speaker && !b.hidden && !b.text.trim().is_empty())
        .ok_or("missing_block")?;
    let bind = |bid: &str| Access::bind(state, headers, pid.into(), revision, bid.into(), Some(role.id.clone()));
    let access = bind(&anchor.id)?;
    access.check_block(state, headers, None)?;
    let source = style::revision(doc, &proposal.style_rev)?;
    style_inputs(state, headers, &access, doc, source).map_err(|_| "source_unavailable")?;
    let draft = proposal.draft(doc, &id)?;
    let rows = style_rows(&paths, &book, revision, &role.id, &proposal.target)?;
    let (mut scope, delta) = style::scope(&book, &proposal, &draft, &rows)?;
    let mut diagnostics = BTreeMap::new();
    let mut plans = BTreeMap::new();
    let mut proof = Vec::new();
    let mut losses = Vec::new();
    let previous = match &proposal.target {
        style::Target::Block { block_id } => scope.sources.get(block_id).and_then(Option::as_ref),
        _ => delta.previous.as_ref(),
    };
    if let Some(old) = previous {
        style_inputs(state, headers, &access, doc, style::revision(doc, old)?)
            .map_err(|_| "previous_source_unavailable")?;
    }
    for bid in &scope.changed {
        let access = bind(bid)?;
        let block = book.blocks().find(|b| b.id == *bid).ok_or("missing_block")?;
        let params = book.params_of(block);
        // Recompiling a diagnostic candidate must not redraw its random seed on apply.
        let seed = if params.seed_mode == "random"
            && !params.model_profile.as_ref().is_some_and(|p| p.request.contains_key("seed"))
        {
            let serial = Uuid::parse_str(&id).map_err(|_| "stale_plan")?;
            Some((serial.as_u128() as u64 % crate::engines::tts_host::SEED_RANGE).to_string())
        } else {
            None
        };
        let candidate = Candidate {
            request_id: id.clone(), expected_revision: revision,
            performance: CandidatePerformance {
                plan_id: id.clone(), route: Route::TtsStyle, variant: "style".into(), seed, budget: 1,
            },
            match_previous: None, voice: None, rate: None, check: None,
        };
        let calculation = match assemble_for(state, headers, &access, &candidate, &book, Some(&draft)) {
            Ok(value) => value,
            Err(error) => {
                let reason = match error {
                    Invalid => "invalid_plan",
                    Stale => "stale_inputs",
                    Inapplicable => "inapplicable_tts_style",
                };
                scope.constraints.push(format!("{bid}:{reason}"));
                continue;
            }
        };
        let plan = &calculation.plan;
        proof.push(fingerprint(&(plan, &calculation.keys.target_key, &calculation.keys.render_key))?);
        losses.extend(plan.losses.iter().map(|loss| format!("{bid}:{loss}")));
        if let Some(Some(key)) = scope.sources.get(bid) {
            let old = style::revision(doc, key)?;
            losses.extend(old.features.keys().filter(|axis| !plan.targets.contains_key(*axis))
                .map(|axis| format!("{bid}:{axis}:removed")));
        }
        losses.extend(plan.targets.keys().filter(|axis| !plan.provenance.contains_key(*axis))
            .map(|axis| format!("{bid}:{axis}:target_only")));
        diagnostics.insert(bid.clone(), json!({
            "constraints":plan.constraints, "axes":plan.targets, "source":plan.snapshot.transition.source,
            "engine":plan.engine, "languages":plan.snapshot.language_plan
        }));
        plans.insert(bid.clone(), calculation.plan);
    }
    if scope.constraints.is_empty() {
        let mut projected = book.clone();
        let updated = projected.performance.as_mut().ok_or("missing_performance")?;
        if !matches!(proposal.change, style::Change::Bind) {
            updated.styles.get_or_insert_with(Vec::new).push(draft.clone());
        }
        match delta.update(updated, false) {
            Err(reason) => scope.constraints.push(reason),
            Ok(()) => {
                if projected.validate_performance().is_err()
                    || crate::speech::acting::check_transition(&book, &projected, false, &Default::default()).is_err()
                {
                    scope.constraints.push("requires_unlink".into());
                }
            }
        }
    }
    access.check_block(state, headers, None)?;
    let pending = Pending {
        pid: pid.into(), revision, id, proposal, document: fingerprint(&book)?, proof,
        changed: scope.changed.clone(), losses,
    };
    Ok(Review { pending, delta, draft, scope, diagnostics, plans })
}

fn check_recording(dir: &std::path::Path, doc: &Performance, key: &str) -> Result<(), String> {
    let style = style::revision(doc, key)?;
    if style::manual(style) { return Ok(()); }
    let sample = doc.samples.iter().flatten().find(|s| s.id == style.id && s.rev == style.rev)
        .filter(|s| s.consent && s.purpose == Purpose::Style).ok_or("source_unavailable")?;
    match (sample.storage, sample.availability) {
        (Storage::Parameters, Availability::Detached) => Ok(()),
        (Storage::Project, Availability::Available) => {
            let op = storage::operation_id(dir, sample)?;
            if dir.join(format!(".remove-{op}")).try_exists().map_err(|e| e.to_string())? {
                return Err("source_unavailable".into());
            }
            let file = std::fs::File::open(dir.join(format!("performance-{op}.wav"))).map_err(|e| e.to_string())?;
            storage::verify_sample_pcm(sample, std::io::BufReader::new(file), || Ok(()), false)?;
            Ok(())
        }
        _ => Err("source_unavailable".into()),
    }
}

#[derive(serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct SceneTarget {
    chapter: String,
    scene: String,
    role: String,
    block: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum SceneRequest {
    List { role: String, chapter: Option<String> },
    Preview { target: SceneTarget, mode: SceneMode },
    Apply { target: SceneTarget, plan_id: String, confirmed: bool },
    Undo { target: SceneTarget, undo_operation: String, confirmed: bool },
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum SceneMode {
    Start { mood: String, action: SceneAction, strength: f64, steps: u32 },
    Carry,
    Reset,
    Suggest,
}

fn scene_state(row: &scenes::Row) -> Value {
    json!({"mood":row.mood, "style":row.style, "origin":row.origin,
        "step":row.step.as_ref().map(|s| json!({"number":s.number,"steps":s.transition.steps,
            "action":s.transition.action,"strength":s.transition.strength}))})
}

fn installed_director(state: &AppState) -> Result<app::llm::LlmProvider, String> {
    use crate::engines::models;
    if models::llm_backend(&state.models_root, "llm") != models::LlmBackend::Local {
        return Err("unavailable".into());
    }
    let (mt_model, mmproj) = models::resolve_mt(&state.models_root, &models::load_selection(&state.models_root));
    let open = app::llm::LlmOpen {
        llama_bin: &state.llama_bin, mt_model: &mt_model, mmproj: &mmproj,
        repo_root: &state.repo_root, models_root: &state.models_root,
    };
    app::llm::open(&open, app::llm::LlmMode::Text)
}

fn execute_scene(
    state: &AppState, headers: &HeaderMap, pid: &str, nonce: Uuid, revision: u64, request: SceneRequest,
) -> Result<Value, String> {
    let history = &state.acting_leases.styles;
    let paths = api::paths(state);
    let bind = |target: &SceneTarget| {
        let access = Access::bind(state, headers, pid.into(), revision, target.block.clone(), Some(target.role.clone()))?;
        access.check_block(state, headers, None)?;
        Ok::<_, String>(access)
    };
    let reply = match request {
        SceneRequest::List { role, chapter } => {
            let book = acting::read_book(&paths, pid, revision).map_err(|_| app::PROJECT_CHANGED)?;
            book.validate_performance_pid(pid)?;
            let doc = book.performance.as_ref().ok_or("missing_performance")?;
            if !doc.characters.iter().flatten().any(|r| r.id == role) { return Err("missing_role".into()); }
            let chapters: Vec<_> = book.chapters.iter().filter(|c|
                doc.scenes.iter().flatten().any(|s| s.chapter == c.id && s.participants.contains(&role)))
                .map(|c| json!({"id":c.id,"title":c.title})).collect();
            let mut scenes = Vec::new();
            if let Some(id) = &chapter {
                let c = book.chapters.iter().find(|c| c.id == *id).ok_or("stale_plan")?;
                let preview = trajectory(&paths, &book, &c.blocks.first().ok_or("missing_block")?.id, revision);
                for scene in doc.scenes.iter().flatten().filter(|s| s.chapter == *id && s.participants.contains(&role)) {
                    let first = c.blocks.iter().position(|b| b.id == scene.first_block).ok_or("missing_block")?;
                    let last = c.blocks.iter().position(|b| b.id == scene.last_block).ok_or("missing_block")?;
                    let mut rows = Vec::new();
                    for block in c.blocks.get(first..=last).ok_or("invalid_trajectory")? {
                        let profile = doc.characters.iter().flatten().find(|p| p.speaker == block.speaker);
                        if profile.is_some_and(|p| p.id != role) { continue; }
                        let row = preview.as_ref().ok().and_then(|p| p.rows.iter().find(|r|
                            r.block == block.id && r.scene == scene.id && r.role == role));
                        let reason = if block.hidden { Some("hidden") }
                            else if profile.is_none() { Some("unknown") }
                            else if scene.changes.iter().any(|change| change.block_id == block.id && change.origin == Origin::User) { Some("manual") }
                            else if block.text.trim().is_empty() || row.is_none() { Some("inapplicable") }
                            else if scene.changes.iter().any(|change| change.block_id == block.id)
                                || row.is_some_and(|r| editable(&book, r).is_err()) { Some("protected") }
                            else { None };
                        rows.push(json!({"block":block.id,"reason":reason,"state":row.map(scene_state)}));
                    }
                    scenes.push(json!({"id":scene.id,"first":scene.first_block,"last":scene.last_block,
                        "reset":scene.reset,"rows":rows}));
                }
            }
            let cache = history.lock()?;
            let undo = cache.scene_undo.get(pid).filter(|(_, target, applied)|
                target.role == role && Some(&target.chapter) == chapter.as_ref() && applied.0.revision + 1 == revision)
                .map(|(id, target, _)| json!({"undo_operation":id,"target":target}));
            json!({"rev":revision,"role":role,"chapter":chapter,"chapters":chapters,"scenes":scenes,"undo":undo})
        }
        SceneRequest::Preview { target, mode } => {
            let access = bind(&target)?;
            let serial = Uuid::new_v4();
            {
                let mut cache = history.lock()?;
                cache.transitions.remove(&nonce);
                cache.scene_requests.insert(nonce, serial);
            }
            let provider;
            let edit = match mode {
                SceneMode::Reset => Transition::Reset,
                SceneMode::Carry => Transition::Carry,
                SceneMode::Start { mood, action, strength, steps } => {
                    if action == SceneAction::Unknown || !(strength > 0.0 && strength <= 1.0) || steps == 0 {
                        return Err("bad_request".into());
                    }
                    Transition::Manual(SceneTransition {
                        id: crate::speech::project::new_id(), block_id: target.block.clone(),
                        steps, until_block: None, action, strength, addressee: None,
                    }, mood)
                }
                SceneMode::Suggest => {
                    let Ok(local) = installed_director(state) else {
                        return Ok(json!({"rev":revision,"target":target,"plan_id":null,"reason":"unavailable"}));
                    };
                    provider = local;
                    Transition::Suggest(&provider)
                }
            };
            let plan = access.preview_transition(state, headers, revision, &target.chapter, &target.role, edit);
            match plan {
                Ok(plan) => {
                    if plan.before.id != target.scene { return Err("stale_plan".into()); }
                    let rows: Vec<_> = plan.original.rows.iter().zip(&plan.proposed.rows)
                        .filter(|(_, row)| plan.affected.contains(&row.block))
                        .map(|(old, row)| json!({"block":row.block,"before":scene_state(old),"after":scene_state(row)})).collect();
                    let id = Uuid::new_v4().to_string();
                    let reply = json!({"rev":revision,"target":target,"plan_id":id,"rows":rows,"losses":plan.losses});
                    let mut cache = history.lock()?;
                    if cache.scene_requests.get(&nonce) != Some(&serial) { return Err("stale_plan".into()); }
                    cache.transitions.insert(nonce, (id, target, plan));
                    reply
                }
                Err(Stale) => return Err("stale_plan".into()),
                Err(_) => json!({"rev":revision,"target":target,"plan_id":null,"reason":"inapplicable"}),
            }
        }
        SceneRequest::Apply { target, plan_id, confirmed } => {
            bind(&target)?;
            let plan = {
                let mut cache = history.lock()?;
                if !confirmed || !cache.transitions.get(&nonce).is_some_and(|(id, scope, plan)|
                    *id == plan_id && *scope == target && plan.revision == revision && plan.access.target().0 == pid)
                { return Err("stale_plan".into()); }
                cache.transitions.remove(&nonce).ok_or("stale_plan")?.2
            };
            let applied = plan.apply(state, headers)?;
            let id = Uuid::new_v4().to_string();
            let reply = json!({"rev":revision+1,"target":target,"plan_id":plan_id,"undo_operation":id,"undone":false});
            if app::project_revision_at(&state.workspace.join(pid))? != revision+1 { return Err(app::PROJECT_CHANGED.into()); }
            history.lock()?.scene_undo.insert(pid.into(), (id, target, applied));
            return Ok(reply);
        }
        SceneRequest::Undo { target, undo_operation, confirmed } => {
            let access = bind(&target)?;
            let mut applied = {
                let mut cache = history.lock()?;
                if !confirmed || !cache.scene_undo.get(pid).is_some_and(|(id, scope, applied)|
                    *id == undo_operation && *scope == target && applied.0.revision + 1 == revision)
                { return Err("stale_undo".into()); }
                cache.scene_undo.remove(pid).ok_or("stale_undo")?.2
            };
            applied.0.access = access;
            applied.undo(state, headers)?;
            if app::project_revision_at(&state.workspace.join(pid))? != revision+1 { return Err(app::PROJECT_CHANGED.into()); }
            return Ok(json!({"rev":revision+1,"target":target,"undo_operation":undo_operation,"undone":true}));
        }
    };
    let (owner, _) = super::credentials(headers, pid.into()).map_err(|_| "acting_forbidden")?;
    state.acting_leases.verify(&owner, nonce).map_err(|_| "acting_forbidden")?;
    if app::project_revision_at(&state.workspace.join(pid))? != revision { return Err(app::PROJECT_CHANGED.into()); }
    Ok(reply)
}

fn execute_style(
    state: &AppState, headers: &HeaderMap, pid: &str, request: StyleRequest, bytes: &[u8],
) -> Result<Value, String> {
    const OP: &str = "performance/style-plan";
    let (owner, nonce) = super::credentials(headers, pid.into()).map_err(|_| "acting_forbidden")?;
    let nonce = nonce.ok_or("acting_forbidden")?;
    let revision = request.expected_revision;
    let id = Uuid::parse_str(&request.request_id).map_err(|_| "bad_request")?;
    if id.is_nil() || id.to_string() != request.request_id { return Err("bad_request".into()); }
    let leases = &state.acting_leases;
    let history = &leases.styles;
    let ticket = Ticket::begin(state, owner.clone(), nonce, revision, OP, id, bytes)?;
    let Some(ticket) = ticket else {
        if matches!(&request.action, StyleAction::Scene(_)) {
            leases.verify(&owner, nonce).map_err(|_| "acting_forbidden")?;
        } else {
            leases.verify_replay(&owner, nonce, OP, id)?;
        }
        return history.lock()?.replies.get(&(nonce, id)).cloned().ok_or_else(|| "request_conflict".into());
    };
    let dir = state.workspace.join(pid);
    if app::project_revision_at(&dir)? != revision { return Err(app::PROJECT_CHANGED.into()); }
    if state.acting.current().m2 || crate::speech::say::archive::card(&state.workspace, pid).is_some() {
        return Err("acting_forbidden".into());
    }
    let (delta, expected, review) = match request.action {
        StyleAction::CreateRole { block_id, speaker, confirmed } => {
            if !confirmed { return Err("confirmation_required".into()); }
            return storage::with_write_snapshot(&state.workspace, pid, |snapshot| {
                if app::project_revision_at(&dir)? != revision { return Err(app::PROJECT_CHANGED.into()); }
                let mut book = storage::load_snapshot(&state.workspace, pid, snapshot)?;
                book.validate_performance_pid(pid)?;
                book.validate_performance()?;
                let role = role_binding::create(&mut book, &block_id, &speaker)?;
                let mut cache = history.lock()?;
                ticket.commit_locked(state, || {
                    if state.acting.current().m2 { return Err("acting_forbidden".into()); }
                    storage::save_snapshot(&state.workspace, pid, &book, snapshot, storage::Media::None)
                })?;
                let reply = json!({"rev":app::project_revision_at(&dir)?, "character_id":role});
                cache.pending.remove(&nonce);
                cache.style_requests.remove(&nonce);
                cache.replies.insert((nonce, id), reply.clone());
                Ok(reply)
            });
        }
        StyleAction::Scene(action) => {
            let reply = execute_scene(state, headers, pid, nonce, revision, action)?;
            if reply.get("undone").is_some() {
                history.lock()?.replies.insert((nonce, id), reply.clone());
            }
            return Ok(reply);
        }
        StyleAction::List => {
            let book = acting::read_book(&api::paths(state), pid, revision).map_err(|_| app::PROJECT_CHANGED)?;
            book.validate_performance_pid(pid)?;
            let document = fingerprint(&book)?;
            let undo = history.lock()?.undo.get(pid).filter(|u| u.revision == revision && u.document == document)
                .map(|u| u.id.clone());
            let styles: Vec<_> = book.performance.iter().flat_map(|d| d.styles.iter().flatten())
                .filter(|s| s.purpose == Purpose::Style)
                .map(|s| json!({"style_rev":format!("{}@{}", s.id, s.rev),"name":s.name,
                    "sample_lang":s.sample_lang,"axes":s.features.keys().collect::<Vec<_>>() })).collect();
            let roles: Vec<_> = book.performance.iter().flat_map(|d| d.characters.iter().flatten())
                .map(|r| json!({"character_id":r.id,"default":r.default_style_rev,"moods":r.moods})).collect();
            leases.verify(&owner, nonce).map_err(|_| "acting_forbidden")?;
            if app::project_revision_at(&dir)? != revision { return Err(app::PROJECT_CHANGED.into()); }
            return Ok(json!({"rev":revision,"styles":styles,"roles":roles,"undo_operation":undo,"scene_transitions":true}));
        }
        StyleAction::Preview(proposal) => {
            {
                let mut cache = history.lock()?;
                cache.pending.remove(&nonce);
                cache.style_requests.insert(nonce, id);
            }
            let plan_id = Uuid::new_v4().to_string();
            let review = review_style(state, headers, pid, revision, plan_id.clone(), proposal)?;
            let ready = review.scope.constraints.is_empty() && review.plans.len() == review.scope.changed.len();
            let reply = json!({
                "rev":revision, "plan_id":ready.then_some(&plan_id), "proposal":review.pending.proposal,
                "selected":review.delta.selected, "axes":review.draft.features.iter()
                    .map(|(k,f)| (k, f.low)).collect::<BTreeMap<_,_>>(),
                "scope":review.scope, "frozen":review.delta.frozen, "losses":review.pending.losses,
                "diagnostics":review.diagnostics
            });
            let mut cache = history.lock()?;
            if cache.style_requests.get(&nonce) != Some(&id) { return Err("stale_plan".into()); }
            leases.verify(&owner, nonce).map_err(|_| "acting_forbidden")?;
            if app::project_revision_at(&dir)? != revision { return Err(app::PROJECT_CHANGED.into()); }
            if ready { cache.pending.insert(nonce, review.pending); }
            return Ok(reply);
        }
        StyleAction::Apply { plan_id, confirmed, changed, losses } => {
            let plan = history.lock()?.pending.get(&nonce).cloned().ok_or("stale_plan")?;
            if !confirmed || plan.id != plan_id || plan.revision != revision || plan.pid != pid
                || plan.changed != changed || plan.losses != losses
            {
                return Err("confirmation_required".into());
            }
            let review = review_style(state, headers, pid, revision, plan_id, plan.proposal)?;
            if !review.scope.constraints.is_empty() || review.pending.document != plan.document
                || review.pending.proof != plan.proof || review.pending.changed != changed
                || review.pending.losses != losses
            {
                return Err("stale_plan".into());
            }
            (review.delta.clone(), plan.document, Some(review))
        }
        StyleAction::Undo { undo_operation, confirmed } => {
            let undo = history.lock()?.undo.get(pid).cloned().ok_or("stale_undo")?;
            if !confirmed || undo.id != undo_operation || undo.revision != revision {
                return Err("stale_undo".into());
            }
            (undo.delta, undo.document, None)
        }
    };
    storage::with_write_snapshot(&state.workspace, pid, |snapshot| {
        if app::project_revision_at(&dir)? != revision { return Err(app::PROJECT_CHANGED.into()); }
        let mut book = storage::load_snapshot(&state.workspace, pid, snapshot)?;
        if fingerprint(&book)? != expected { return Err("stale_plan".into()); }
        let paths = api::paths(state);
        let rows = style_rows(&paths, &book, revision, &delta.role, &delta.target)?;
        if let Some(review) = &review {
            let (scope, _) = style::scope(&book, &review.pending.proposal, &review.draft, &rows)?;
            if scope != review.scope { return Err("stale_plan".into()); }
            for bid in &scope.changed {
                let block = book.blocks().find(|b| b.id == *bid).ok_or("missing_block")?;
                let context = acting::context(&book, block, &rows)?;
                let choice = selection(&book, context.binding).map_err(|_| "stale_reading")?;
                if book.settings.auto_stress && crate::engines::stress::installed(&paths.repo_root) {
                    return Err("stale_plan".into());
                }
                let prepared = choice.prepare(&paths, &book, block).map_err(|_| "stale_reading")?;
                let plan = review.plans.get(bid).ok_or("stale_plan")?;
                if Some(&prepared.reading) != context.binding.reading.as_ref()
                    || prepared.reading != plan.snapshot.reading || prepared.mapped.map != plan.range_map
                    || choice.language_plan != plan.snapshot.language_plan || context.role.id != delta.role
                    || plan.snapshot.revision != revision || plan.snapshot.block_id != *bid
                    || plan.engine != book.engine_of(block)
                {
                    return Err("stale_reading".into());
                }
                let sample = plan.sample.as_ref().map(|reference| {
                    book.performance.iter().flat_map(|d| d.samples.iter().flatten())
                        .find(|s| s.id == reference.id && s.rev == review.draft.rev)
                        .ok_or("source_unavailable")
                }).transpose()?;
                plan.check(sample).map_err(|_| "stale_plan")?;
                plan.check_current_binding(context.binding)?;
            }
        }
        let doc = book.performance.as_mut().ok_or("missing_performance")?;
        // Removing a block override can expose an inherited recording, not just a stored override.
        let restored = match &delta.target {
            style::Target::Block { block_id } if delta.previous.is_none() => {
                let role = doc.characters.iter().flatten().find(|r| r.id == delta.role).ok_or("missing_role")?;
                let mood = rows.iter().find(|row| row.block == *block_id).and_then(|row| row.mood.as_ref());
                match mood {
                    Some(key) => Some(role.moods.get(key).ok_or("missing_mood")?),
                    None => role.default_style_rev.as_ref(),
                }
            }
            _ => delta.previous.as_ref(),
        };
        if let Some(old) = restored {
            check_recording(&dir, doc, old).map_err(|_| "previous_source_unavailable")?;
        }
        if let Some(review) = &review {
            check_recording(&dir, doc, &review.pending.proposal.style_rev)?;
            if !matches!(review.pending.proposal.change, style::Change::Bind) {
                doc.styles.get_or_insert_with(Vec::new).push(review.draft.clone());
            }
        }
        delta.update(doc, review.is_none())?;
        book.validate_performance()?;
        let document = fingerprint(&book)?;
        let mut cache = history.lock()?;
        if let Some(review) = &review {
            if cache.pending.get(&nonce).is_none_or(|p| p.id != review.pending.id) {
                return Err("stale_plan".into());
            }
        }
        ticket.commit_locked(state, || {
            if state.acting.current().m2 { return Err("acting_forbidden".into()); }
            storage::save_snapshot(&state.workspace, pid, &book, snapshot, storage::Media::None)
        })?;
        let saved = app::project_revision_at(&dir)?;
        let mut reply = json!({"rev":saved, "undone":review.is_none()});
        if review.is_some() {
            let undo = Undo { id: Uuid::new_v4().to_string(), revision: saved, document, delta };
            reply["undo_operation"] = json!(undo.id);
            cache.undo.insert(pid.into(), undo);
        } else {
            cache.undo.remove(pid);
        }
        cache.pending.remove(&nonce);
        cache.style_requests.remove(&nonce);
        cache.replies.insert((nonce, id), reply.clone());
        Ok(reply)
    })
}

pub(crate) async fn style_plan(
    axum::extract::State(state): axum::extract::State<AppState>,
    axum::extract::Path(pid): axum::extract::Path<String>,
    axum::Extension(Expected(expected)): axum::Extension<Expected>,
    request: axum::extract::Request,
) -> Result<Response, Response> {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let (owner, nonce) = super::credentials(&headers, pid.clone())?;
    state.acting_leases.verify(&owner, nonce.ok_or_else(super::denied)?)?;
    let bad = || app::refuse(axum::http::StatusCode::BAD_REQUEST, "bad_request", "style");
    if !headers.get("content-type").and_then(|h| h.to_str().ok()).and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json")) { return Err(bad()); }
    let bytes = axum::body::to_bytes(body, 256 * 1024).await.map_err(|_| bad())?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') { return Err(bad()); }
    if serde_json::from_slice::<Value>(&bytes).map_err(|_| bad())?.get("proposal").is_some() {
        let command: super::agent::EditorRequest = serde_json::from_slice(&bytes).map_err(|_| bad())?;
        if Some(command.expected_revision) != expected { return Err(bad()); }
        let nonce = nonce.ok_or_else(super::denied)?;
        let value = app::joined(tokio::task::spawn_blocking(move || {
            super::agent::editor(&state, owner, nonce, command)
        }).await)?.map_err(|_| super::denied())?;
        return Ok(([("cache-control", "no-store")], axum::Json(value)).into_response());
    }
    let action: StyleRequest = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    if Some(action.expected_revision) != expected { return Err(bad()); }
    let value = app::joined(tokio::task::spawn_blocking(app::carry(move || {
        execute_style(&state, &headers, &pid, action, &bytes)
    })).await)?.map_err(|e| match e.as_str() {
        "acting_forbidden" => super::denied(),
        "bad_request" => bad(),
        "request_conflict" | "stale_plan" | "stale_undo" | "confirmation_required" | "source_unavailable"
        | "previous_source_unavailable" | "missing_role" | "missing_style" | "invalid_style" | "missing_mood"
        | "stale_style" | "missing_binding" | "invalid_trajectory" | "role_mismatch" | "missing_block"
        | "missing_performance" | "stale_reading" => app::refuse(axum::http::StatusCode::CONFLICT, &e, "style"),
        _ if e.starts_with(app::PROJECT_CHANGED) => super::changed(),
        _ => app::refuse(axum::http::StatusCode::SERVICE_UNAVAILABLE, "acting_unavailable", "style"),
    })?;
    let mut response = axum::Json(value).into_response();
    response.headers_mut().insert("cache-control", axum::http::HeaderValue::from_static("no-store"));
    Ok(response)
}

struct Calculation {
    reference: Option<Arc<reference_review::Review>>,
    inputs: acting::Inputs,
    rows: Vec<scenes::Row>,
    plan: PerformancePlan,
    keys: compile::Keys,
}

fn style_inputs<'a>(
    state: &AppState, headers: &HeaderMap, access: &Access, doc: &'a Performance, revision: &StyleRevision,
) -> Result<(BTreeMap<String, f64>, Option<&'a PerformanceSample>), Status> {
    let (pid, _) = access.target();
    if style::manual(revision) && revision.purpose == Purpose::Style
        && !doc.samples.iter().flatten().any(|s| s.id == revision.id && s.rev == revision.rev)
    {
        return Ok((revision.features.iter().map(|(k, f)| (k.clone(), f.low)).collect(), None));
    }
    let mut targets = BTreeMap::new();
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
    Ok((targets, Some(source)))
}

fn assemble(
    state: &AppState, headers: &HeaderMap, access: &Access, candidate: &Candidate, book: &SpeechProject,
) -> Result<Calculation, Status> {
    assemble_for(state, headers, access, candidate, book, None)
}

fn assemble_for(
    state: &AppState, headers: &HeaderMap, access: &Access, candidate: &Candidate, book: &SpeechProject,
    proposed: Option<&StyleRevision>,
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
    let reference = reference_review::approved(state, headers, pid, bid, candidate, book)
        .map_err(|_| Inapplicable)?;
    let inputs = match &reference {
        Some(review) if proposed.is_none() => review.inputs(state, pid, candidate, reading, &rows, book),
        Some(_) => return Err(Inapplicable),
        None => acting::Inputs::preview(&paths, pid, bid, candidate, reading, &rows, book),
    }.map_err(|_| Inapplicable)?;
    let snapshot = &inputs.snapshot;
    let mapped = inputs.mapped();
    let engine = crate::engines::get(&inputs.engine).ok_or(Inapplicable)?;
    let mut languages = BTreeMap::new();
    let language = &snapshot.language_plan;
    for lang in std::iter::once(&language.speech_lang).chain(language.segments.iter().map(|s| &s.speech_lang)) {
        if !crate::engines::supports(&engine, &lang.effective) {
            return Err(Inapplicable);
        }
        let tone = style::tone(&lang.effective);
        let axes = acting::delivery::axes(acting::delivery::directs(&engine, inputs.voice_kind), tone);
        languages.insert(lang.effective.as_str(), compile::LanguageSupport { axes, tone });
    }
    let accepted: Vec<_> = rows.iter().filter(|r| r.block == bid).cloned().collect();
    let locks: BTreeSet<_> = context.role.locks.iter().chain(binding.locks.iter().flatten())
        .map(String::as_str).collect();
    if candidate.rate.is_some_and(|r| r != 1.0) && (locks.contains("pace")
        || accepted.iter().any(|row| row.locks.iter().any(|lock| lock == "pace")))
    {
        return Err(Inapplicable);
    }
    let revision = match proposed {
        Some(style) => Some(style),
        None => context.style.map(|key| style::revision(doc, key).map_err(|_| Stale)).transpose()?,
    };
    let (mut targets, sample) = match revision {
        Some(revision) => style_inputs(state, headers, access, doc, revision)?,
        None => (BTreeMap::new(), None),
    };
    if binding.sample.as_ref().is_some_and(|s| sample.is_none_or(|current| current.id != s.id || current.purpose != s.purpose)) {
        return Err(Inapplicable);
    }
    let paired = candidate.performance.variant == "pair";
    let scope = if binding.style_rev.is_some() { compile::Scope::Block }
        else if context.mood.is_some_and(|key| context.role.moods.contains_key(key)) { compile::Scope::Scene }
        else { compile::Scope::Role };
    let delivery = acting::delivery::Delivery::build(
        binding, revision, sample, scope, paired && candidate.rate.is_some(), &mut targets,
    )?;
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
        controls: delivery.controls(), report: delivery.report.as_ref(), targets,
    })?;
    if paired && (candidate.rate.is_none() == plan.commands.is_empty()) {
        return Err(Inapplicable);
    }
    plan.check_current_binding(binding).map_err(|_| Stale)?;
    let keys = sound_keys(&plan, &inputs.render_base, &inputs.artifacts, inputs.seed, candidate.rate)?;
    inputs.check_plan(&paths, &plan, &rows)?;
    access.check_block(state, headers, None).map_err(|_| Stale)?;
    Ok(Calculation { inputs, rows, plan, keys, reference })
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
    fn reference_limit_counts_the_last_frame_and_rejects_incomplete_wav() {
        use reference_review::whole_wav;
        let mut wav = crate::audio::wavio::encode_wav(&[0.2; 24000], 24000, 1);
        assert_eq!(whole_wav(&wav, 1.0), Ok((24000, 24000)));
        assert_eq!(whole_wav(&wav, 23999.0 / 24000.0), Err("reference_duration"));
        assert!(whole_wav(&wav[..wav.len() - 2], 1.0).is_err());
        wav[0] = 0;
        assert!(whole_wav(&wav, 1.0).is_err());
    }

    #[tokio::test]
    async fn leased_reference_review() {
        use crate::engines::qwen_tts;
        use axum::http::StatusCode;
        use tower::ServiceExt;
        if !crate::mcp::isolated_test("speech::acting_api::plans::tests::leased_reference_review") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let dir = &state.voices_dir;
        fs::create_dir_all(dir).unwrap();
        let pcm = vec![0.2; 2400];
        let wav = crate::audio::wavio::encode_wav(&pcm, 24000, 1);
        let reset = || {
            fs::write(dir.join("Parent.wav"), &wav).unwrap();
            fs::write(dir.join("Parent.json"), br#"{"consent":"own"}"#).unwrap();
            fs::write(dir.join("Child.wav"), &wav).unwrap();
            fs::write(dir.join("Child.json"), br#"{"consent":"own","variant_of":"Parent","variant":"soft"}"#).unwrap();
            fs::write(dir.join("Child.txt"), "Exact.").unwrap();
        };
        reset();
        let mut book = project::from_text("book", "Hello.", "A");
        book.settings.one_voice = true;
        book.settings.voice = Some("Child".into());
        book.settings.engine = qwen_tts::ENGINE.into();
        let block = book.chapters[0].blocks[0].clone();
        book.performance = Some(serde_json::from_value(json!({
            "schema":1,"characters":[{"id":"reader","speaker":block.speaker,"traits":[],
                "moods":{},"locks":[],"overrides":{},"calibrations":[]}],
            "bindings":[{"schema":1,"blockId":block.id,"mode":"off"}]
        })).unwrap());
        speech::save(&workspace, "book", &book).unwrap();
        let file = speech::project_path(&workspace, "book");
        let before = fs::read(&file).unwrap();
        app::service::record_port(8797);
        let router = crate::build_router(state.clone());
        let open = AppState::author_performance_request(8797, "book", "one", None, Some(1), false).unwrap();
        let response = router.clone().oneshot(open).await.unwrap();
        let nonce = response.headers()["x-acting-nonce"].to_str().unwrap();
        let post = |body| AppState::author_audition_request(8797, "book", "one", nonce, 1, "reference", body).unwrap();
        let listen = |mode: Requested| json!({"action":"reference_audio","request_id":Uuid::new_v4().to_string(),
            "block_id":block.id,"role_id":"reader","mode":mode});
        for case in ["absent", "agent", "spoof", "context"] {
            let mut request = post(listen(Requested::InContext));
            match case {
                "absent" => { request.headers_mut().remove("x-acting-nonce"); }
                "agent" => { request.headers_mut().insert("x-speech-agent", "1".parse().unwrap()); }
                "spoof" => { request.headers_mut().insert("x-speech-window", "live".parse().unwrap()); }
                _ => (),
            }
            let actor = if case == "context" { "agent" } else { "studio" };
            let reply = app::RequestContext::new(actor.into(), None).run(router.clone().oneshot(request)).await.unwrap();
            assert_eq!(reply.status(), StatusCode::FORBIDDEN, "{case}");
        }
        let send = |body| router.clone().oneshot(post(body));
        assert_eq!(send(listen(Requested::Auto)).await.unwrap().status(), StatusCode::CONFLICT);
        for (case, mode) in [
            ("seek", Requested::InContext), ("wrong", Requested::InContext),
            ("audio", Requested::InContext), ("rights", Requested::XVectorOnly),
            ("text", Requested::XVectorOnly), ("parent", Requested::InContext),
        ] {
            reset();
            let mut body = listen(mode);
            let audio = send(body.clone()).await.unwrap();
            if audio.status() != StatusCode::OK {
                let status = audio.status();
                let reason = axum::body::to_bytes(audio.into_body(), 8192).await.unwrap();
                panic!("reference playback ({case}): {status} {}", String::from_utf8_lossy(&reason));
            }
            assert_eq!(axum::body::to_bytes(audio.into_body(), 8192).await.unwrap().as_ref(), wav.as_slice());
            tokio::time::sleep(std::time::Duration::from_millis(110)).await;
            let transcript = (mode == Requested::InContext).then_some("Exact.");
            body["action"] = json!("confirm");
            body["decision"] = json!({"played":[[0,2400]],"consent":true,"transcript":transcript});
            if case == "seek" { body["decision"]["played"] = json!([[2399,2400]]); }
            if case == "wrong" { body["decision"]["transcript"] = json!("exact."); }
            let reply = send(body.clone()).await.unwrap();
            if matches!(case, "seek" | "wrong") {
                assert_eq!(reply.status(), StatusCode::CONFLICT);
                continue;
            }
            assert_eq!(reply.status(), StatusCode::OK);
            let reply: Value = serde_json::from_slice(&axum::body::to_bytes(reply.into_body(), 4096).await.unwrap()).unwrap();
            assert_eq!(reply["plan_mode"], json!(mode));
            let proof = state.acting_leases.references.confirmed(Uuid::parse_str(nonce).unwrap());
            proof.verify(&state, &book).unwrap();
            let (heard, rate) = crate::audio::wavio::read_mono_f32(&dir.join("Child.wav")).unwrap();
            assert_eq!(rate, qwen_tts::SAMPLE_RATE);
            let (samples, prepared) = proof.adapter_input().unwrap();
            let request = qwen_tts::Say {
                text: "Hello.", lang: "en", speaker: None, reference: Some((samples, prepared.ref_text)),
                instruct: None, seed: 1, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 10,
            };
            assert_eq!(request.reference, Some((heard.as_slice(), transcript)));
            assert_eq!(prepared.x_vector_only_mode, transcript.is_none().then_some(true));
            assert_eq!(send(listen(Requested::Auto)).await.unwrap().status(), StatusCode::CONFLICT);
            assert_eq!(send(body).await.unwrap().status(), StatusCode::CONFLICT);
            match case {
                "rights" => fs::write(dir.join("Child.json"), br#"{"consent":"","variant_of":"Parent"}"#),
                "text" => fs::write(dir.join("Child.txt"), "Other."),
                "parent" => fs::write(dir.join("Parent.json"), br#"{"consent":"permitted"}"#),
                _ => fs::write(dir.join("Child.wav"), crate::audio::wavio::encode_wav(&[-0.2; 2400], 24000, 1)),
            }.unwrap();
            assert!(proof.verify(&state, &book).is_err());
        }
        assert_eq!(fs::read(file).unwrap(), before);
    }

    #[tokio::test]
    async fn native_reading_uses_the_draft_revision_and_editor_lease() {
        if !crate::mcp::isolated_test("speech::acting_api::plans::tests::native_reading_uses_the_draft_revision_and_editor_lease") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let mut book = project::from_text("Book", "Автор", "A");
        book.settings.auto_stress = false;
        let bid = &book.chapters[0].blocks[0].id;
        speech::save(&workspace, "book", &book).unwrap();
        app::service::record_port(8797);
        let _router = crate::build_router(AppState::new(root.path()));
        let (_, nonce) = AppState::author_open_performance("book", "edit", Some(1)).await.unwrap();
        let example: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
        let mut language = example["plans"][0]["snapshot"]["languagePlan"].clone();
        language["segments"] = json!([]);
        let draft = json!({"expected_revision":1,"action":{"select":{
            "original":{"id":bid,"rev":1,"digest":digest("Автор")},
            "selected":{"id":"edition","rev":2,"digest":digest("кот кот")},
            "text":"кот кот","approved":true,"requires_translation":false,
            "language_plan":language,"language_confirmed":true
        }}});
        let view = AppState::author_reading("book", "edit", &nonce, bid, false, draft.clone()).await.unwrap();
        assert_eq!(view["rev"], 1);
        let commit = json!({"request_id":Uuid::new_v4().to_string(),"draft":draft,
            "preview_id":view["preview_id"],"confirmed":true});
        let denied = AppState::author_reading("book", "other", &nonce, bid, true, commit.clone()).await;
        assert_eq!(denied.unwrap_err(), "acting_window_only");
        assert_eq!(app::project_revision_at(&workspace.join("book")).unwrap(), 1);
        let saved = AppState::author_reading("book", "edit", &nonce, bid, true, commit).await.unwrap();
        assert_eq!(saved["rev"], 2);
        assert_eq!(speech::load(&workspace, "book").unwrap().reading_revisions["edition@2"], "кот кот");
    }

    #[tokio::test]
    async fn native_style_plan_rejects_superseded_preview_and_uses_new_lease_for_undo() {
        if !crate::mcp::isolated_test("speech::acting_api::plans::tests::native_style_plan_rejects_superseded_preview_and_uses_new_lease_for_undo") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let mut book = project::from_text("Book", "Hello.\n\nHello.", "A");
        book.chapters[0].blocks[0].id = "line".into();
        book.chapters[0].blocks[1].speaker = "B".into();
        book.cast.insert("A".into(), "shared".into());
        book.cast.insert("B".into(), "shared".into());
        book.performance = Some(serde_json::from_value(json!({
            "schema":1,"characters":[
                {"id":"first","speaker":"A","traits":[],"moods":{},"locks":[],"overrides":{},"calibrations":[]},
                {"id":"second","speaker":"B","traits":[],"moods":{},"locks":[],"overrides":{},"calibrations":[]}
            ],
            "styles":[{"id":"old","rev":1,"name":"Old","sampleLang":"en","purpose":"style",
                "analyzerVersion":features::VERSION,"features":{"pace":{"low":1,"high":1,
                "confidence":0,"origin":"user","observations":[]}}}],
            "bindings":[{"schema":1,"blockId":"line","mode":"explicit","styleRev":"old@1"}]
        })).unwrap());
        speech::save(&workspace, "book", &book).unwrap();
        let file = speech::project_path(&workspace, "book");
        let before = fs::read(&file).unwrap();
        app::service::record_port(8797);
        let _router = crate::build_router(AppState::new(root.path()));
        let (_, nonce) = AppState::author_open_performance("book", "edit", Some(1)).await.unwrap();
        let request = |rev: u64, action: Value| json!({
            "expected_revision":rev, "request_id":Uuid::new_v4().to_string(), "action":action
        });
        let call = |body: Value| AppState::author_style_plan("book", "edit", &nonce, body["expected_revision"].as_u64().unwrap(), body);
        assert_eq!(AppState::author_style_plan("book", "edit", &nonce, 2, request(1, json!("list"))).await.unwrap_err(), "bad_request");
        let preview = |role: &str| request(1, json!({"preview":{
            "character_id":role,"target":"default","style_rev":"old@1",
            "change":{"edit":{"name":"Quiet","axes":{"pace":0.8}}}
        }}));
        let apply = |view: &Value| request(1, json!({"apply":{
            "plan_id":view["plan_id"],"confirmed":true,"changed":view["scope"]["changed"],"losses":view["losses"]
        }}));
        let view = call(preview("first")).await.unwrap();
        assert!(view["plan_id"].is_string());
        assert_eq!(view["scope"]["skipped"], json!(["line"]));
        assert_eq!(call(preview("unknown")).await.unwrap_err(), "missing_role");
        assert_eq!(call(apply(&view)).await.unwrap_err(), "stale_plan");
        assert_eq!(fs::read(&file).unwrap(), before);
        let view = call(preview("first")).await.unwrap();
        let saved = call(apply(&view)).await.unwrap();
        assert_eq!(saved["rev"], 2);
        let current = speech::load(&workspace, "book").unwrap();
        assert_eq!(current.cast, book.cast);
        let doc = current.performance.as_ref().unwrap();
        let roles = doc.characters.as_ref().unwrap();
        assert_eq!(roles[0].default_style_rev.as_deref(), Some("old@2"));
        assert!(roles[1].default_style_rev.is_none());
        assert_eq!(doc.bindings, book.performance.as_ref().unwrap().bindings);
        AppState::author_close_performance("book", "edit", &nonce).await.unwrap();
        let (_, fresh) = AppState::author_open_performance("book", "new", Some(2)).await.unwrap();
        let undo = request(2, json!({"undo":{"confirmed":true,"undo_operation":saved["undo_operation"]}}));
        assert_eq!(call(undo.clone()).await.unwrap_err(), "acting_window_only");
        let result = AppState::author_style_plan("book", "new", &fresh, 2, undo).await.unwrap();
        assert_eq!(result["rev"], 3);
        let restored = speech::load(&workspace, "book").unwrap().performance.unwrap();
        assert_eq!(restored.characters, book.performance.unwrap().characters);
        assert_eq!(restored.styles, doc.styles);
    }

    #[tokio::test]
    async fn style_confirmation_replay_writer_conflict_and_reopened_undo() {
        crate::app::RequestContext::new("window:main".into(), None).run(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            fs::create_dir(&workspace).unwrap();
            fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
            let state = AppState::new(root.path());
            let mut book = project::from_text("Book", "Hello.", "A");
            book.chapters[0].blocks[0].id = "manual".into();
            book.cast.insert("A".into(), "original".into());
            book.performance = Some(serde_json::from_value(json!({
                "schema":1, "characters":[{"id":"reader","speaker":"A","traits":[],"moods":{},
                    "locks":[],"overrides":{},"calibrations":[]}],
                "styles":[{"id":"old","rev":1,"name":"Old","sampleLang":"en","purpose":"style",
                    "analyzerVersion":features::VERSION,"features":{"pace":{"low":1,"high":1,
                    "confidence":0,"origin":"user","observations":[]}}}],
                "bindings":[{"schema":1,"blockId":"manual","mode":"explicit","styleRev":"old@1"}]
            })).unwrap());
            speech::save(&workspace, "book", &book).unwrap();
            let file = speech::project_path(&workspace, "book");
            let before = fs::read(&file).unwrap();
            let mut headers = HeaderMap::new();
            headers.insert("x-speech-window", "main".parse().unwrap());
            headers.insert("x-acting-editor", "editor".parse().unwrap());
            capture::open_test(&state, &mut headers);
            let call = |headers: &HeaderMap, body: &Value| {
                let bytes = serde_json::to_vec(body).unwrap();
                execute_style(&state, headers, "book", serde_json::from_slice(&bytes).unwrap(), &bytes)
            };
            let request = |rev: u64, action: Value| json!({
                "request_id":Uuid::new_v4().to_string(),"expected_revision":rev,"action":action
            });
            let preview = request(1, json!({"preview":{"character_id":"reader","target":"default",
                "style_rev":"old@1","change":{"copy":{"name":"Slow","axes":{"pace":0.7}}}}}));
            let mut agent = headers.clone();
            agent.insert("x-speech-agent", "0".parse().unwrap());
            assert!(call(&agent, &preview).is_err());
            let view = call(&headers, &preview).unwrap();
            assert!(view["plan_id"].is_string(), "{view}");
            assert_eq!(view["scope"]["skipped"], json!(["manual"]));
            let apply = |confirmed: bool, changed: Value, losses: Value| request(1, json!({
                "apply":{"plan_id":view["plan_id"], "confirmed":confirmed,"changed":changed,"losses":losses}
            }));
            for invalid in [
                apply(false, json!([]), json!([])), apply(true, json!(["manual"]), json!([])),
                apply(true, json!([]), json!(["invented"])),
            ] {
                assert_eq!(call(&headers, &invalid).unwrap_err(), "confirmation_required");
            }
            let mut changed = book.clone();
            changed.chapters[0].blocks[0].lang = "fr".into();
            fs::write(&file, serde_json::to_vec(&changed).unwrap()).unwrap();
            assert!(call(&headers, &apply(true, json!([]), json!([]))).is_err());
            fs::write(&file, &before).unwrap();
            let rejected = apply(true, json!([]), json!([]));
            let conflict = crate::app::RequestContext::new("window:main".into(), Some(0))
                .run(async { call(&headers, &rejected) }).await;
            assert!(conflict.unwrap_err().starts_with(app::PROJECT_CHANGED));
            assert_eq!(fs::read(&file).unwrap(), before);
            let confirmed = apply(true, json!([]), json!([]));
            let saved = call(&headers, &confirmed).unwrap();
            assert_eq!(saved["rev"], 2);
            assert_eq!(call(&headers, &confirmed).unwrap(), saved);
            let mut forged = confirmed.clone();
            forged["action"]["apply"]["losses"] = json!(["modified"]);
            assert_eq!(call(&headers, &forged).unwrap_err(), "request_conflict");
            assert_eq!(call(&headers, &apply(true, json!([]), json!([]))).unwrap_err(), app::PROJECT_CHANGED);
            let applied = speech::load(&workspace, "book").unwrap();
            assert_eq!(applied.cast, book.cast);
            let doc = applied.performance.as_ref().unwrap();
            assert_eq!(doc.characters.as_ref().unwrap()[0].default_style_rev.as_deref(), view["selected"].as_str());
            assert_eq!(doc.styles.as_ref().unwrap().len(), 2);
            let old = headers.clone();
            capture::open_test(&state, &mut headers);
            assert_eq!(call(&headers, &request(2, json!("list"))).unwrap()["undo_operation"], saved["undo_operation"]);
            let undo = request(2, json!({"undo":{"confirmed":true,"undo_operation":saved["undo_operation"]}}));
            assert!(call(&old, &undo).is_err());
            assert_eq!(call(&headers, &undo).unwrap()["rev"], 3);
            let restored = speech::load(&workspace, "book").unwrap();
            assert_eq!(restored.cast, book.cast);
            let restored = restored.performance.unwrap();
            assert_eq!(restored.styles, doc.styles);
            assert_eq!(restored.bindings, doc.bindings);
            assert!(restored.characters.unwrap()[0].default_style_rev.is_none());
        }).await;
    }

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
