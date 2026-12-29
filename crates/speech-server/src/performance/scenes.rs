use super::types::{
    self, CharacterProfile, Focus, Language, LanguagePlan, LanguageSource, LineReviewContext,
    LineReviewEvidence, Origin, Reading, SceneAction, ScenePlan, SceneTransition, StateChange,
    Status::{self, Inapplicable, Invalid, Stale},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub(crate) struct ChapterInput<'a> {
    pub id: &'a str,
    pub revision: u64,
    pub roles: &'a [CharacterProfile],
    pub project_language: Option<&'a Language>,
    pub blocks: &'a [Block<'a>],
}

#[derive(Clone, Debug)]
pub(crate) struct Block<'a> {
    pub id: String,
    pub chapter: String,
    pub order: u32,
    pub visible: bool,
    pub role: String,
    pub text: String,
    pub reading: Reading,
    pub language: LanguagePlan,
    pub permitted: BTreeSet<u32>,
    pub manual: Option<StateChange>,
    pub tempo: Option<(String, f64)>,
    pub carry_from_previous_scene: bool,
    pub focus: Option<Focus>,
    pub review: Option<(&'a LineReviewContext, &'a LineReviewEvidence)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Step {
    pub transition: SceneTransition,
    pub number: u32,
    pub from_mood: Option<String>,
    pub from_style: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub chapter: String,
    pub scene: String,
    pub block: String,
    pub order: u32,
    pub role: String,
    pub mood: Option<String>,
    pub style: Option<String>,
    pub origin: Option<Origin>,
    pub locks: Vec<String>,
    pub tempo: Option<(String, f64)>,
    pub step: Option<Step>,
    pub focus: Option<Focus>,
    pub language: LanguagePlan,
    pub reading: Reading,
    pub conflict: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cue {
    pub revision: u64,
    pub previous: Row,
    pub current: Row,
    pub intent: String,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Preview {
    pub rows: Vec<Row>,
    pub cues: Vec<Cue>,
}

impl Preview {
    pub(crate) fn check_cue(&self, cue: &Cue) -> Result<(), Status> {
        if self.cues.contains(cue) {
            Ok(())
        } else {
            Err(Stale)
        }
    }
}

fn resolved(language: &Language) -> Result<(), Status> {
    let tag = &language.effective;
    if language.source == LanguageSource::Unknown || tag.trim().is_empty()
        || tag.eq_ignore_ascii_case("auto") || tag.eq_ignore_ascii_case("und")
        || tag.split('-').any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return Err(Inapplicable);
    }
    Ok(())
}

impl Block<'_> {
    fn check_language(&self, role: &CharacterProfile, project: Option<&Language>) -> Result<(), Status> {
        let plan = &self.language;
        plan.check(&self.text, &self.reading, &|offset| self.permitted.contains(&offset))?;
        let speech = &plan.speech_lang;
        let block = (speech.source == LanguageSource::Block).then_some(speech);
        let character = role.speech_lang.as_ref().map(|tag| Language {
            selected: tag.clone(),
            effective: tag.clone(),
            source: LanguageSource::Character,
            engine_code: None,
            pronunciation: None,
        });
        let select = |segment| types::resolve_speech(
            &plan.source_lang, project, character.as_ref(), block, segment,
        );
        resolved(speech)?;
        if select(None).effective != speech.effective {
            return Err(Stale);
        }
        for segment in &plan.segments {
            resolved(select(Some(plan.speech_at(segment.from))))?;
        }
        Ok(())
    }

    fn checked_focus(&self) -> Result<Option<Focus>, Status> {
        let Some(focus) = &self.focus else { return Ok(None) };
        focus.check(&self.text)?;
        let Some((context, evidence)) = self.review else { return Ok(None) };
        if context.block_id != self.id || context.original != self.reading.original
            || context.selected != self.reading.selected
            || context.prepared_digest != self.reading.prepared_digest
            || context.language_plan_digest != types::line_language_plan_digest(&self.language)?
        {
            return Err(Stale);
        }
        evidence.revalidate(context)?;
        if self.permitted.contains(&focus.from) && self.permitted.contains(&focus.to)
            && evidence.contains_focus(focus)
        {
            return Ok(Some(focus.clone()));
        }
        Ok(None)
    }

    fn adjacent(&self, previous: &Self) -> bool {
        previous.visible && previous.order.checked_add(1) == Some(self.order)
    }
}

#[derive(Default)]
struct State {
    mood: Option<String>,
    origin: Option<Origin>,
    ramp: Option<(Step, usize)>,
}

impl State {
    fn style(&self, role: &CharacterProfile) -> Option<String> {
        match &self.mood {
            Some(id) => Some(role.moods[id].clone()),
            None => role.default_style_rev.clone(),
        }
    }
}

fn check_change(change: &StateChange, block: &Block<'_>, role: &CharacterProfile) -> Result<(), Status> {
    if change.block_id != block.id || change.character_id != role.id || !block.visible {
        return Err(Inapplicable);
    }
    if change.reset == change.mood_id.is_some() {
        return Err(Invalid);
    }
    if change.mood_id.as_ref().is_some_and(|id| !role.moods.contains_key(id)) {
        return Err(Inapplicable);
    }
    Ok(())
}

pub(crate) fn preview(input: ChapterInput<'_>, scenes: &[ScenePlan]) -> Result<Preview, Status> {
    if input.id.trim().is_empty() || input.revision >= 1 << 53 {
        return Err(Invalid);
    }
    let mut roles = BTreeMap::new();
    for role in input.roles {
        if role.id.trim().is_empty() || roles.insert(role.id.as_str(), role).is_some() {
            return Err(Invalid);
        }
    }
    let blocks = input.blocks;
    let mut indices = BTreeMap::new();
    let mut tempos = BTreeMap::new();
    for (i, block) in blocks.iter().enumerate() {
        if block.chapter != input.id {
            return Err(Stale);
        }
        if block.id.trim().is_empty() || indices.insert(block.id.as_str(), i).is_some()
            || i > 0 && blocks[i - 1].order >= block.order
        {
            return Err(Invalid);
        }
        let role = roles.get(block.role.as_str()).ok_or(Inapplicable)?;
        if let Some(change) = &block.manual {
            if change.origin != Origin::User {
                return Err(Invalid);
            }
            check_change(change, block, role)?;
        }
        if let Some((id, rate)) = &block.tempo {
            if id.trim().is_empty() || tempos.insert(id.as_str(), i).is_some()
                || !(0.7..=1.3).contains(rate)
            {
                return Err(Invalid);
            }
        }
        if block.visible {
            if block.text.trim().is_empty() {
                return Err(Inapplicable);
            }
            block.check_language(role, input.project_language)?;
        } else if block.tempo.is_some() || block.focus.is_some() || block.carry_from_previous_scene {
            return Err(Inapplicable);
        }
    }

    let index = |id: &str| indices.get(id).copied();
    let mut windows = Vec::new();
    let mut scene_ids = BTreeSet::new();
    let mut transition_ids = BTreeSet::new();
    for scene in scenes {
        if scene.chapter != input.id {
            return Err(Stale);
        }
        if scene.id.trim().is_empty() || !scene_ids.insert(&scene.id)
            || scene.transitions.iter().any(|id| id.trim().is_empty() || !transition_ids.insert(id))
        {
            return Err(Invalid);
        }
        let first = index(&scene.first_block).ok_or(Stale)?;
        let last = index(&scene.last_block).ok_or(Stale)?;
        if first > last {
            return Err(Invalid);
        }
        if !blocks[first].visible || !blocks[last].visible {
            return Err(Inapplicable);
        }
        scene.check_transitions(index)?;
        for list in [&scene.participants, &scene.addressees] {
            let mut seen = BTreeSet::new();
            for id in list {
                if !seen.insert(id) {
                    return Err(Invalid);
                }
                if !roles.contains_key(id.as_str()) {
                    return Err(Inapplicable);
                }
            }
        }
        windows.push((first, last, scene));
    }
    windows.sort_by_key(|window| window.0);
    let mut output = Preview { rows: Vec::new(), cues: Vec::new() };
    let mut states = BTreeMap::<&str, State>::new();
    let mut previous_end = None;
    for (first, last, scene) in windows {
        if previous_end.is_some_and(|end| end >= first) {
            return Err(Invalid);
        }
        let range = first..=last;
        let mut marks = BTreeSet::new();
        for id in &scene.tempo_marks {
            let i = tempos.get(id.as_str()).ok_or(Stale)?;
            if !range.contains(i) || !marks.insert(*i) {
                return Err(Invalid);
            }
        }
        let mut changes = BTreeMap::new();
        for change in &scene.changes {
            let i = index(&change.block_id).ok_or(Stale)?;
            if !range.contains(&i) || changes.insert(i, change).is_some() {
                return Err(Invalid);
            }
            check_change(change, &blocks[i], roles[blocks[i].role.as_str()])?;
        }
        let mut details = BTreeMap::new();
        for detail in scene.transition_details.iter().flatten() {
            let i = indices[detail.block_id.as_str()];
            let until = detail.until_block.as_ref().map_or(last, |id| indices[id.as_str()]);
            if !blocks[until].visible || changes.get(&i).is_none_or(|change| change.reset) {
                return Err(Inapplicable);
            }
            if details.insert(i, (detail, until)).is_some() {
                return Err(Invalid);
            }
        }

        if scene.reset || !blocks[first].carry_from_previous_scene
            || first == 0 || previous_end != Some(first - 1) || !blocks[first].adjacent(&blocks[first - 1])
        {
            states.clear();
        } else {
            states.retain(|id, state| {
                state.ramp = None;
                scene.participants.iter().any(|role| role == *id)
            });
        }
        previous_end = Some(last);
        for i in range {
            let block = &blocks[i];
            let adjacent = i > first && block.adjacent(&blocks[i - 1]);
            if !block.visible || (i > first && !adjacent) {
                states.clear();
            }
            if !block.visible {
                continue;
            }
            if !scene.participants.contains(&block.role) || i != first && block.carry_from_previous_scene {
                return Err(Inapplicable);
            }
            let role = roles[block.role.as_str()];
            let locked = |axis: &str| role.locks.iter().any(|lock| lock == axis);
            let state = states.entry(&role.id).or_default();
            let mut conflict = false;
            if let Some(change) = block.manual.as_ref().or_else(|| changes.get(&i).copied()) {
                state.ramp = None;
                if locked("mood") || locked("style") {
                    conflict = true;
                } else {
                    if block.manual.is_none() && !locked("transition") {
                        if let Some(&(detail, until)) = details.get(&i) {
                            state.ramp = Some((Step {
                                transition: detail.clone(),
                                number: 0,
                                from_mood: state.mood.clone(),
                                from_style: state.style(role),
                            }, until));
                        }
                    }
                    state.mood = change.mood_id.clone();
                    state.origin = Some(change.origin);
                }
            }
            let mut step = None;
            if let Some((mut next, until)) = state.ramp.take() {
                if i <= until {
                    next.number += 1;
                    step = Some(next.clone());
                    if next.number < next.transition.steps && i < until {
                        state.ramp = Some((next, until));
                    }
                }
            }
            let tempo = if marks.contains(&i) && (locked("tempo") || locked("pace")) {
                conflict = true;
                None
            } else if marks.contains(&i) {
                block.tempo.clone()
            } else {
                None
            };
            let row = Row {
                chapter: input.id.into(),
                scene: scene.id.clone(),
                block: block.id.clone(),
                order: block.order,
                role: role.id.clone(),
                mood: state.mood.clone(),
                style: state.style(role),
                origin: state.origin,
                locks: role.locks.clone(),
                tempo,
                step,
                focus: block.checked_focus()?,
                language: block.language.clone(),
                reading: block.reading.clone(),
                conflict,
            };
            if adjacent && !conflict && !locked("action") && !locked("intent")
                && row.step.as_ref().is_some_and(|s| {
                    s.transition.action != SceneAction::Unknown && s.transition.strength > 0.0
                })
            {
                let previous = output.rows.last().ok_or(Inapplicable)?;
                if previous.language.speech_lang.effective == row.language.speech_lang.effective
                    && previous.language.profile == row.language.profile
                    && previous.language.segments.is_empty() && row.language.segments.is_empty()
                {
                    output.cues.push(Cue {
                        revision: input.revision,
                        previous: previous.clone(),
                        current: row.clone(),
                        intent: scene.intent.clone(),
                    });
                }
            }
            output.rows.push(row);
        }
    }
    Ok(output)
}

#[cfg(test)]
#[path = "scenes_tests.rs"]
mod tests;
