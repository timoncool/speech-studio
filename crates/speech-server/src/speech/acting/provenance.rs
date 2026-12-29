use super::SpeechProject;
use crate::performance::types::{Availability, BlockBinding, PerformancePlan, TakePerformance, TextRevision};
use std::collections::{HashMap, HashSet};

impl TakePerformance {
    pub(in crate::speech) fn unlink(&mut self) {
        self.reproducible = false;
        self.reasons.push("author_unlinked".into());
    }

    pub(in crate::speech) fn unlinked(&self) -> bool {
        !self.reproducible && self.reasons.iter().any(|reason| reason == "author_unlinked")
    }
}

impl SpeechProject {
    pub(in crate::speech) fn acting_binding(
        &self, role_id: &str, block_id: &str, selected: &TextRevision, sample_id: &str, sample_rev: u32,
    ) -> Result<&BlockBinding, String> {
        self.validate_performance()?;
        let doc = self.performance.as_ref().ok_or("missing performance")?;
        let role = doc.characters.iter().flatten().find(|r| r.id == role_id).ok_or("missing character")?;
        self.blocks().find(|b| b.id == block_id && b.speaker == role.speaker)
            .ok_or("block does not belong to character")?;
        let binding = doc.bindings.iter().flatten().find(|b| b.block_id == block_id)
            .ok_or("missing binding")?;
        if binding.reading.as_ref().map(|r| &r.selected) != Some(selected) {
            return Err("stale binding reading".into());
        }
        let reference = binding.sample.as_ref().filter(|r| r.id == sample_id).ok_or("sample not bound")?;
        let sample = doc.samples.iter().flatten().find(|s| s.id == reference.id && s.rev == sample_rev)
            .ok_or("missing sample revision")?;
        if sample.availability != Availability::Available || !sample.consent {
            return Err("sample unavailable or without consent".into());
        }
        Ok(binding)
    }

    pub(in crate::speech) fn acting_history(
        &self, block_id: &str, number: u32,
    ) -> Result<(&TakePerformance, &PerformancePlan), String> {
        self.validate_performance()?;
        self.recorded_plans().find(|(entry, _)| entry.block_id == block_id && entry.take == number)
            .ok_or_else(|| "missing recorded performance".into())
    }

    // Document validation has already checked the plan and block foreign keys.
    fn recorded_plans(&self) -> impl Iterator<Item = (&TakePerformance, &PerformancePlan)> {
        let plans: HashMap<_, _> = self.performance.iter().flat_map(|doc| doc.plans.iter().flatten())
            .map(|plan| ((&plan.snapshot.block_id, &plan.id), plan)).collect();
        self.performance.iter().flat_map(|doc| doc.takes.iter().flatten())
            .map(move |entry| (entry, plans[&(&entry.block_id, &entry.plan_id)]))
    }

    pub(in crate::speech) fn resolved_takes(&self) -> impl Iterator<Item = (&TakePerformance, bool)> {
        let bindings: HashMap<_, _> = self.performance.iter().flat_map(|doc| doc.bindings.iter().flatten())
            .map(|b| (&b.block_id, b)).collect();
        let available: HashSet<_> = self.performance.iter().flat_map(|doc| doc.samples.iter().flatten())
            .filter(|s| s.consent && s.availability == Availability::Available).map(|s| &s.id).collect();
        self.recorded_plans().map(move |(entry, plan)| {
            let managed = entry.reproducible && entry.qc != crate::performance::types::Qc::Unavailable
                && bindings.get(&entry.block_id).is_some_and(|binding| {
                    binding.reading.as_ref() == Some(&plan.snapshot.reading)
                        && plan.snapshot.reading.approved && plan.check_current_binding(binding).is_ok()
                        && plan.sample.as_ref().is_none_or(|sample| {
                            binding.sample.as_ref() == Some(sample) && available.contains(&sample.id)
                        })
                });
            (entry, managed)
        })
    }

    pub(in crate::speech) fn managed_takes(&self) -> Vec<serde_json::Value> {
        self.resolved_takes().map(|(entry, managed)| {
            let mut row = serde_json::json!({
                "block_id": entry.block_id, "take": entry.take, "plan_id": entry.plan_id,
                "recipe_hash": entry.recipe_hash, "managed": managed,
            });
            if !managed {
                row["reason"] = if entry.unlinked() { "unlinked" } else { "listen_only" }.into();
            }
            row
        }).collect()
    }

    // parse_put drops server-issued provenance and reset_moved_checks clears copied blocks.
    // Neither normalization may conceal a claim on a recorded take.
    pub(in crate::speech) fn check_submitted_recordings(&self, body: &serde_json::Value) -> Result<(), String> {
        use serde_json::Value;
        let Some(doc) = &self.performance else { return Ok(()) };
        let keys: HashSet<_> = doc.takes.iter().flatten().map(|t| (t.block_id.as_str(), t.take)).collect();
        if keys.is_empty() { return Ok(()) }
        let mut recorded = HashMap::new();
        let mut files = HashSet::new();
        for block in self.blocks() {
            for take in &block.takes {
                let key = (block.id.as_str(), take.n);
                if keys.contains(&key) {
                    recorded.insert(key, take);
                    if !take.file.is_empty() {
                        files.insert(take.file.to_lowercase());
                    }
                }
            }
        }
        for chapter in body["chapters"].as_array().into_iter().flatten() {
            for block in chapter["blocks"].as_array().into_iter().flatten() {
                let Some(id) = block["id"].as_str() else { continue };
                for take in block["takes"].as_array().into_iter().flatten() {
                    let Some(n) = take["n"].as_u64().and_then(|n| u32::try_from(n).ok()) else { continue };
                    if let Some(prior) = recorded.get(&(id, n)) {
                        let original = serde_json::to_value(prior).map_err(|e| e.to_string())?;
                        for field in ["origin", "comparison", "key_recording", "metadata_recording",
                            "recording_rename", "qc", "pending_recording", "alignment_trial", "matched_audio"]
                        {
                            if take.get(field).is_some_and(|value| value != &original[field]) {
                                return Err("cannot change recorded provenance".into());
                            }
                        }
                    } else if take.get("file").and_then(Value::as_str).is_some_and(|file| files.contains(&file.to_lowercase())) {
                        return Err("cannot adopt a recorded file".into());
                    }
                }
            }
        }
        Ok(())
    }

    pub(in crate::speech) fn check_editor_history(&self, next: &SpeechProject) -> Result<(), String> {
        use crate::speech::project::approved_number;
        let old: HashMap<_, _> = self.blocks().map(|b| (&b.id, b)).collect();
        let updated: HashMap<_, _> = next.blocks().map(|b| (&b.id, b)).collect();
        let mut protected = HashSet::new();
        for (entry, _) in self.recorded_plans() {
            let before = old[&entry.block_id];
            let after = updated.get(&entry.block_id).ok_or("cannot remove recorded block")?;
            let number = entry.take;
            let recorded = before.takes.iter().find(|t| t.n == number).ok_or("missing recording")?;
            let mut matching = after.takes.iter().filter(|t| t.n == number);
            let submitted = matching.next().ok_or("missing recording")?;
            if matching.next().is_some() || submitted.file != recorded.file || submitted.source != recorded.source {
                return Err("cannot edit a recorded performance".into());
            }
            if !recorded.file.is_empty() {
                protected.insert(recorded.file.to_lowercase());
            }
            if entry.unlinked() {
                continue;
            }
            if submitted != recorded {
                return Err("cannot edit a recorded performance".into());
            }
            for (prior, submitted) in [(before.active, after.active), (before.pinned, after.pinned),
                (approved_number(before), approved_number(after))]
            {
                if (prior == Some(number)) != (submitted == Some(number)) {
                    return Err("cannot change a recorded performance selection".into());
                }
            }
        }
        for block in next.blocks() {
            for take in &block.takes {
                if take.source != "managed" && (protected.is_empty() || !protected.contains(&take.file.to_lowercase())) {
                    continue;
                }
                let prior = old.get(&block.id).and_then(|b| b.takes.iter().find(|t| t.n == take.n));
                if prior.is_none_or(|t| t.file != take.file || t.source != take.source) {
                    return Err("cannot adopt a managed recording".into());
                }
            }
        }
        Ok(())
    }
}

pub(in crate::speech) fn check_transition(
    before: &SpeechProject, next: &SpeechProject, replay: bool,
    projected: &HashSet<(String, u32)>,
) -> Result<(), String> {
    let Some(old) = before.performance.as_ref().filter(|doc| !doc.is_empty()) else { return Ok(()) };
    let blocks: HashSet<_> = next.blocks().map(|b| &b.id).collect();
    let prior: HashSet<_> = before.blocks().map(|b| &b.id).collect();
    let Some(doc) = &next.performance else {
        if old.bindings.iter().flatten().all(|b| !blocks.contains(&b.block_id))
            && old.takes.iter().flatten().next().is_none()
            && old.styles.iter().flatten().next().is_none()
            && old.characters.iter().flatten().next().is_none()
            && old.samples.iter().flatten().next().is_none()
            && old.plans.iter().flatten().next().is_none()
            && old.scenes.iter().flatten().next().is_none()
        {
            return Ok(());
        }
        return Err("missing performance history".into());
    };
    if doc.is_empty() {
        // An explicit empty section on a private projection clears metadata only.
        // Every recorded target must have been restored from the locked book.
        if !projected.is_empty() && next.reading_revisions.is_empty()
            && old.takes.iter().flatten().next().is_some()
            && old.takes.iter().flatten().all(|t| projected.contains(&(t.block_id.clone(), t.take)))
            && old.samples.iter().flatten().all(|s| s.availability != Availability::Deleted)
        {
            return Ok(());
        }
        return Err("empty replacement performance".into());
    }
    for (key, text) in &before.reading_revisions {
        if next.reading_revisions.get(key).is_some_and(|value| value != text) {
            return Err("reading revision changed".into());
        }
    }
    let styles: HashMap<_, _> = doc.styles.iter().flatten().map(|s| ((&s.id, s.rev), s)).collect();
    for style in old.styles.iter().flatten() {
        if styles.get(&(&style.id, style.rev)).copied() != Some(style) {
            return Err("style revision removed or changed".into());
        }
    }
    let roles: HashMap<_, _> = doc.characters.iter().flatten().map(|r| (&r.id, r)).collect();
    for role in old.characters.iter().flatten() {
        let Some(current) = roles.get(&role.id) else {
            if next.has_speaker(&role.speaker) {
                return Err("character identity removed".into());
            }
            continue;
        };
        if role.moods.iter().any(|(id, style)| current.moods.get(id) != Some(style)) {
            return Err("mood revision removed or changed".into());
        }
    }
    let plans: HashMap<_, _> = doc.plans.iter().flatten().map(|p| (&p.id, p)).collect();
    let takes: HashMap<_, _> = doc.takes.iter().flatten().map(|t| ((&t.block_id, t.take), t)).collect();
    for take in old.takes.iter().flatten() {
        if takes.get(&(&take.block_id, take.take)).copied() != Some(take) || !plans.contains_key(&take.plan_id) {
            return Err("recorded recipe removed or changed".into());
        }
    }
    for plan in old.plans.iter().flatten() {
        if plans.get(&plan.id).is_some_and(|current| *current != plan) {
            return Err("plan identity reused".into());
        }
    }
    let previous_samples: HashMap<_, _> = old.bindings.iter().flatten()
        .filter_map(|binding| Some((&binding.sample.as_ref()?.id, &binding.block_id))).collect();
    for binding in doc.bindings.iter().flatten() {
        let Some(reference) = &binding.sample else { continue };
        if reference.purpose == crate::performance::types::Purpose::Line
            && previous_samples.get(&reference.id).is_some_and(|owner| *owner != &binding.block_id)
        {
            return Err("line recording belongs to another block".into());
        }
    }
    let samples: HashMap<_, _> = doc.samples.iter().flatten().map(|s| (&s.id, s)).collect();
    for sample in old.samples.iter().flatten() {
        if sample.availability == Availability::Deleted && samples.get(&sample.id).copied() != Some(sample) {
            return Err("deleted sample cannot be restored".into());
        }
        if let Some(current) = samples.get(&sample.id) {
            if sample.audio != current.audio || sample.reading != current.reading || sample.purpose != current.purpose
                || sample.rev != current.rev || (!sample.consent && current.consent)
                || (current.availability == Availability::Available
                    && (sample.asset_id != current.asset_id || sample.transcript != current.transcript))
            {
                return Err("sample identity or consent changed".into());
            }
        }
    }
    if !replay && (doc.bindings.iter().flatten().any(|b| !prior.contains(&b.block_id)
        && (b.reading.is_some() || b.sample.is_some() || b.reference_mode.is_some()))
        || doc.plans.iter().flatten().any(|p| !prior.contains(&p.snapshot.block_id)))
    {
        return Err("new block cannot inherit recorded performance".into());
    }
    Ok(())
}
