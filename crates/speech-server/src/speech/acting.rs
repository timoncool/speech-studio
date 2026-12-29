use super::project::{Block, SpeechProject};
use std::collections::{BTreeMap, HashMap};

pub(super) mod language;
mod provenance;
pub(super) mod raw_take;
pub(super) mod style;
pub(super) mod evidence;
#[cfg(test)]
mod style_tests;
#[cfg(test)]
mod style_plan_tests;
pub(super) use provenance::check_transition;
#[cfg(test)]
mod state_tests;

pub(super) enum Transition<'a> {
    Reset,
    Carry,
    Manual(crate::performance::types::SceneTransition, String),
    Suggest(&'a crate::app::llm::LlmProvider),
}

fn move_entry<T>(map: &mut BTreeMap<String, T>, from: &str, to: &str) {
    if let Some(value) = map.remove(from) {
        map.insert(to.to_owned(), value);
    }
}

impl SpeechProject {
    fn has_speaker(&self, name: &str) -> bool {
        self.blocks().any(|b| b.speaker == name)
            || self.cast.contains_key(name) || self.characters.contains_key(name)
            || self.cast_engines.contains_key(name) || self.cast_params.contains_key(name)
            || self.cast_fx.contains_key(name)
    }

    pub(super) fn rename_role(&mut self, id: &str, to: &str) -> Result<(), String> {
        let roles = self.performance.as_ref().and_then(|doc| doc.characters.as_ref())
            .ok_or("missing character profiles")?;
        let role = roles.iter().find(|r| r.id == id).ok_or("missing character")?;
        let from = role.speaker.clone();
        if from == to {
            return Ok(());
        }
        if to.trim().is_empty() || roles.iter().any(|r| r.speaker == to) || self.has_speaker(to)
        {
            return Err("empty or occupied character name".into());
        }
        move_entry(&mut self.cast, &from, to);
        move_entry(&mut self.characters, &from, to);
        move_entry(&mut self.cast_engines, &from, to);
        move_entry(&mut self.cast_params, &from, to);
        move_entry(&mut self.cast_fx, &from, to);
        for line in self.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
            if line.speaker == from {
                line.speaker = to.to_owned();
            }
        }
        for profile in self.performance.iter_mut().flat_map(|doc| doc.characters.iter_mut().flatten()) {
            if profile.id == id {
                profile.speaker = to.to_owned();
            }
        }
        Ok(())
    }
}

pub(super) fn clear_new_block(block: &mut Block) {
    block.takes.clear();
    block.active = None;
    block.pinned = None;
    block.review.clear();
    block.approved_take = None;
    block.approved_take_inferred = false;
    block.ab.clear();
    block.error = None;
    block.own_ref = None;
    block.own_ref_cleared = false;
}

pub(super) fn reconcile_roles(before: &SpeechProject, next: &mut SpeechProject) -> Result<(), String> {
    let Some(old) = &before.performance else { return Ok(()) };
    let Some(doc) = &mut next.performance else { return Ok(()) };
    if doc.is_empty() {
        return Ok(());
    }
    if let Some(history) = &old.styles {
        let styles = doc.styles.get_or_insert_with(Vec::new);
        let keys: std::collections::HashSet<_> = styles.iter().map(|s| (s.id.clone(), s.rev)).collect();
        styles.extend(history.iter().filter(|s| !keys.contains(&(s.id.clone(), s.rev))).cloned());
    }
    let roles: HashMap<_, _> = old.characters.iter().flatten().map(|r| (&r.id, r)).collect();
    let mut changes = Vec::new();
    for role in doc.characters.iter_mut().flatten() {
        let Some(prior) = roles.get(&role.id) else { continue };
        for (id, style) in &prior.moods {
            role.moods.entry(id.clone()).or_insert_with(|| style.clone());
        }
        if role.speaker != prior.speaker {
            changes.push((role.id.clone(), std::mem::replace(&mut role.speaker, prior.speaker.clone())));
        }
    }
    for (id, to) in changes {
        if to.trim().is_empty() || before.has_speaker(&to) {
            return Err("empty or occupied character name".into());
        }
        let from = &roles[&id].speaker;
        if next.has_speaker(from) {
            next.rename_role(&id, &to)?;
        } else {
            let profile = next.performance.iter_mut().flat_map(|d| d.characters.iter_mut().flatten())
                .find(|r| r.id == id).ok_or("missing character")?;
            profile.speaker = to;
        }
    }
    Ok(())
}
