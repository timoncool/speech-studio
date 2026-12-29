use std::collections::{BTreeMap, HashMap, HashSet};
use serde::de::{Error, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::{Block, SpeechProject};
use crate::performance::types::*;

// Value's normal map visitor overwrites repeated keys before the DTO can reject them.
struct Wire(Value);

impl<'de> Deserialize<'de> for Wire {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Unique;
        impl<'de> Visitor<'de> for Unique {
            type Value = Wire;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("non-null performance data with unique keys")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Wire, M::Error> {
                let mut fields = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if fields.contains_key(&key) {
                        return Err(M::Error::custom("duplicate performance field"));
                    }
                    fields.insert(key, map.next_value::<Wire>()?.0);
                }
                Ok(Wire(Value::Object(fields)))
            }

            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Wire, S::Error> {
                let mut values = Vec::new();
                while let Some(Wire(value)) = seq.next_element()? {
                    values.push(value);
                }
                Ok(Wire(Value::Array(values)))
            }

            fn visit_str<E: Error>(self, v: &str) -> Result<Wire, E> {
                Ok(Wire(v.into()))
            }

            fn visit_bool<E: Error>(self, v: bool) -> Result<Wire, E> {
                Ok(Wire(v.into()))
            }

            fn visit_i64<E: Error>(self, v: i64) -> Result<Wire, E> {
                Ok(Wire(v.into()))
            }

            fn visit_u64<E: Error>(self, v: u64) -> Result<Wire, E> {
                Ok(Wire(v.into()))
            }

            fn visit_f64<E: Error>(self, v: f64) -> Result<Wire, E> {
                Ok(Wire(v.into()))
            }
        }
        input.deserialize_any(Unique)
    }
}

fn same_shape(input: &Value, dto: &Value) -> bool {
    match (input, dto) {
        (Value::Array(a), Value::Array(b)) => a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| same_shape(x, y)),
        (Value::Object(a), Value::Object(b)) => a.len() == b.len()
            && a.iter().all(|(key, x)| b.get(key).is_some_and(|y| same_shape(x, y))),
        (Value::Number(_), Value::Number(_)) => true,
        _ => input == dto,
    }
}

pub(super) fn deserialize_performance<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Performance>, D::Error> {
    let Wire(raw) = Wire::deserialize(input)?;
    // Serde can quote the rejected value, including a private transcript, in the error.
    let doc: Option<Performance> = super::types::present(&raw)
        .map_err(|_| D::Error::custom("invalid performance V1 schema or field"))?;
    // Derived Deserialize accepts positional sequences for structs, unlike the V1 JSON schema.
    if !same_shape(&raw, &serde_json::to_value(&doc).map_err(D::Error::custom)?) {
        return Err(D::Error::custom("invalid performance object shape"));
    }
    Ok(doc)
}

pub(super) fn deserialize_revisions<'de, D: Deserializer<'de>>(input: D) -> Result<BTreeMap<String, String>, D::Error> {
    let Wire(raw) = Wire::deserialize(input)?;
    serde_json::from_value(raw).map_err(|_| D::Error::custom("invalid reading_revisions map"))
}

fn check_features(features: &BTreeMap<String, Feature>) -> Result<(), String> {
    for (name, feature) in features {
        if name.trim().is_empty() || feature.low > feature.high {
            return Err("invalid feature range".into());
        }
    }
    Ok(())
}

fn check_stored_plan(plan: &PerformancePlan, sample: Option<&PerformanceSample>, retained: bool) -> Result<(), Status> {
    if plan.route != Route::VoiceConversion || !retained
        || sample.is_none_or(|source| source.availability == Availability::Available && source.consent)
    {
        return plan.check(sample);
    }
    // Render-time consent is part of the frozen recipe. It is not a new grant
    // to use a deleted recording or a recording imported without consent.
    let vc = plan.conversion.as_ref().ok_or(Status::Invalid)?;
    let source = sample.ok_or(Status::Invalid)?;
    let snap = &plan.snapshot;
    let link = &snap.transition;
    let map = &plan.range_map;
    if (source.availability == Availability::Available && source.transcript.as_ref().is_none_or(|t| !t.confirmed))
        || source.purpose != Purpose::Line || source.id != vc.sample_id || source.rev != vc.sample_rev
        || source.audio != vc.input || source.storage != vc.storage
        || source.reading.as_ref() != Some(&snap.reading.selected)
        || (source.sample_lang != snap.language_plan.speech_lang.effective && source.segments.is_empty())
        || map.version != snap.map_version || map.sn.src_hash != snap.reading.selected.digest
        || map.sn.dst_hash != map.nu.src_hash || map.nu.dst_hash != map.ue.src_hash
    {
        return Err(Status::Stale);
    }
    if link.unavailable.is_some() {
        return Err(Status::Inapplicable);
    }
    if !vc.consent || !vc.full_line || !vc.transcript_confirmed
        || link.source != Source::Library || link.mode != LinkMode::Off || link.previous.is_some()
        || snap.reference_mode != Requested::Auto || plan.reference_policy.is_some()
        || (plan.voice_kind == VoiceKind::Clone && matches!(plan.engine.as_str(), "qwen3-tts" | "qwen3-tts-ru"))
        || !plan.commands.is_empty() || vc.target.from >= vc.target.to || vc.target.sample_rate == 0
        || vc.target.hash == vc.input.hash
    {
        return Err(Status::Invalid);
    }
    Ok(())
}

fn check_map(plan: &PerformancePlan, original: &str, selected: &str) -> Result<(), String> {
    let map = &plan.range_map;
    let reading = &plan.snapshot.reading;
    if map.ue.dst_hash != reading.prepared_digest {
        return Err("prepared text digest mismatch".into());
    }
    let empty = digest("");
    let known = HashMap::from([
        (reading.original.digest.as_str(), original),
        (reading.selected.digest.as_str(), selected),
        (empty.as_str(), ""),
    ]);
    let mut lengths: HashMap<_, _> = known.iter().map(|(&hash, text)| (hash, text.chars().count())).collect();
    let mut length = lengths[reading.selected.digest.as_str()];
    let mut edges: Vec<_> = plan.snapshot.language_plan.segments.iter()
        .flat_map(|segment| [segment.from, segment.to]).collect();
    for stage in [&map.sn, &map.nu, &map.ue] {
        let source = known.get(stage.src_hash.as_str()).copied();
        let mut position = [0, 0];
        for step in &stage.steps {
            let [a, b] = step.src;
            let [c, d] = step.dst;
            let valid = match step.kind {
                MapKind::Copy => a < b && c < d && b - a == d - c,
                MapKind::Replace => a < b && c < d,
                MapKind::Insert => a == b && c < d,
                MapKind::Delete => a < b && c == d,
            };
            if !valid || position != [a, c] || step.owner.is_some_and(|[start, end]| {
                step.kind != MapKind::Insert || start >= end || end as usize > length || !(start..=end).contains(&a)
            }) {
                return Err("invalid range map step".into());
            }
            if let (Some(owner), Some(text)) = (step.owner, source) {
                let unit = scalar_slice(text, owner).map_err(|_| "invalid insertion owner")?;
                if unit.trim() != unit || unit.contains(['<', '>']) {
                    return Err("invalid insertion owner".into());
                }
            }
            if let Some([start, end]) = step.owner {
                let first = edges.partition_point(|edge| *edge <= start);
                if edges.get(first).is_some_and(|edge| *edge < end) {
                    return Err("language boundary splits an insertion owner".into());
                }
            } else if step.kind == MapKind::Insert {
                let first = edges.partition_point(|edge| *edge < a);
                if first % 2 == 1 && edges[first] != a {
                    return Err("unowned insertion inside a language segment".into());
                }
            }
            position = [b, d];
        }
        if stage.src_hash != stage.dst_hash && stage.steps.iter().all(|s| s.kind == MapKind::Copy) {
            return Err("copy-only stage changed digest".into());
        }
        if position[0] as usize != length {
            return Err("incomplete range map".into());
        }
        for (ordinal, edge) in edges.iter_mut().enumerate() {
            let index = stage.steps.partition_point(|step| step.src[1] <= *edge);
            let start = stage.steps.partition_point(|step| step.src[1] < *edge);
            let mut before = 0;
            let mut split = index;
            // A prefix belongs to the segment starting here; a suffix to the segment ending here.
            for insert in stage.steps[start..index].iter().filter(|s| s.kind == MapKind::Insert) {
                let on_right = insert.owner.map_or(ordinal % 2 == 1, |owner| owner[0] == *edge);
                if on_right {
                    before += insert.dst[1] - insert.dst[0];
                    split -= 1;
                } else if before != 0 {
                    return Err("disjoint language segment at insertion".into());
                }
            }
            // Test the actual split after assigning prefixes and suffixes to their owners.
            if split > 0 && split < stage.steps.len() && stage.steps[split].src[0] == *edge
                && stage.steps[split].group.is_some()
                && stage.steps[split - 1].group == stage.steps[split].group
            {
                return Err("language boundary inside a pronunciation group".into());
            }
            let Some(step) = stage.steps.get(index) else {
                *edge = position[1] - before;
                continue;
            };
            if *edge > step.src[0] && step.group.is_some() {
                return Err("language boundary inside a pronunciation group".into());
            }
            if *edge > step.src[0] && step.kind != MapKind::Copy {
                return Err("language boundary inside a replacement".into());
            }
            *edge = step.dst[0] - before + (*edge - step.src[0]);
        }
        if !edges.is_sorted() || edges.chunks_exact(2).any(|pair| pair[0] == pair[1]) {
            return Err("invalid projected language segment".into());
        }
        length = position[1] as usize;
        if (length == 0 && stage.dst_hash != empty)
            || lengths.insert(stage.dst_hash.as_str(), length).is_some_and(|old| old != length)
        {
            return Err("wrong mapped length".into());
        }
        if let (Some(src), Some(dst)) = (source, known.get(stage.dst_hash.as_str())) {
            stage.check(src, dst).map_err(|e| format!("invalid text map: {e:?}"))?;
        }
    }
    Ok(())
}

// SSML hits are reported in replacement-pass order, before wrapper removal
// and whitespace folding. Keep byte spans so regex matches map back to UTF-8
// boundaries of the stored reading, including repeated identical phrases.
fn pronunciation_offsets(
    source: &str, markup: &str, hits: &[speech_text::ssml::Hit],
) -> Result<Vec<(usize, usize)>, String> {
    let mut text = source.to_owned();
    let mut spans: Vec<_> = (0..source.len()).map(|i| (i, i + 1)).collect();
    let mut hits = hits.iter().peekable();
    while let Some(first) = hits.peek().copied() {
        let mut next = String::new();
        let mut mapped = Vec::new();
        let mut cursor = 0;
        while let Some(hit) = hits.next_if(|h| h.rule == first.rule) {
            let from = cursor + text[cursor..].find(&hit.from).ok_or("missing SSML replacement")?;
            let end = from + hit.from.len();
            next.push_str(&text[cursor..from]);
            mapped.extend_from_slice(&spans[cursor..from]);
            let owner = (spans[from].0, spans[end - 1].1);
            if hit.rule == "prosody" {
                let body = hit.from.find('>').ok_or("invalid prosody")? + 1;
                let close = hit.from.rfind('<').ok_or("invalid prosody")?;
                let prefix = hit.to.find(']').ok_or("invalid rate")? + 1;
                mapped.extend(std::iter::repeat_n((owner.0, spans[from + body - 1].1), prefix));
                mapped.extend_from_slice(&spans[from + body..from + close]);
                mapped.extend(std::iter::repeat_n((spans[from + close].0, owner.1), hit.to.len() - prefix - (close - body)));
            } else {
                mapped.extend(std::iter::repeat_n(owner, hit.to.len()));
            }
            next.push_str(&hit.to);
            cursor = end;
        }
        next.push_str(&text[cursor..]);
        mapped.extend_from_slice(&spans[cursor..]);
        text = next;
        spans = mapped;
    }
    static WRAPPERS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)</?(?:speak|p|s|prosody|say-as|voice|lang|mark|audio)\b[^>]*>")
            .expect("SSML wrappers")
    });
    let mut wrappers = WRAPPERS.find_iter(&text).peekable();
    let mut mapped = Vec::with_capacity(markup.len());
    let mut cursor = 0;
    for ch in markup.chars() {
        let start = cursor;
        loop {
            if let Some(tag) = wrappers.next_if(|tag| tag.start() == cursor) {
                cursor = tag.end();
            } else if let Some(space) = text[cursor..].chars().next().filter(|c| c.is_whitespace()) {
                cursor += space.len_utf8();
            } else {
                break;
            }
        }
        if ch == ' ' {
            // A break can introduce a separator with no corresponding source byte.
            let left = if start == 0 { 0 } else { spans[start - 1].1 };
            let right = spans.get(cursor).map_or(source.len(), |span| span.0);
            mapped.push((left.min(right), left.max(right)));
        } else {
            if !text[cursor..].starts_with(ch) {
                return Err("inconsistent SSML pronunciation offsets".into());
            }
            mapped.extend_from_slice(&spans[cursor..cursor + ch.len_utf8()]);
            cursor += ch.len_utf8();
        }
    }
    Ok(mapped)
}

fn provisional(take: &super::Take) -> bool {
    take.source == "own" && !take.file.is_empty() && take.pending_recording.is_some()
}

pub(super) type SceneStates<'a> = HashMap<&'a String, (&'a String, Option<&'a String>)>;

pub(super) fn collect_scene_states<'a>(
    states: &mut SceneStates<'a>, scene: &'a ScenePlan, lines: &'a [Block],
    roles: &HashMap<&String, &CharacterProfile>, changes: &HashMap<&String, &'a StateChange>,
) {
    let mut moods = HashMap::new();
    for line in lines {
        if line.hidden {
            moods.clear();
            continue;
        }
        if let Some(change) = changes.get(&line.id) {
            let role = roles[&change.character_id];
            if !role.locks.iter().any(|lock| matches!(lock.as_str(), "mood" | "style")) {
                moods.insert(&line.speaker, change.mood_id.as_ref());
            }
        }
        states.insert(&line.id, (&scene.id, moods.get(&line.speaker).copied().flatten()));
    }
}

pub(super) fn compatible_live_scene(
    snap: &JobSnapshot, prev: &FrozenTake, role: &CharacterProfile,
    states: &SceneStates<'_>, bindings: &HashMap<&String, &BlockBinding>,
    source: &Block, project_lang: &str,
) -> bool {
    let explicit = |lang: &&str| !lang.is_empty() && !lang.eq_ignore_ascii_case("auto");
    let language = Some(source.lang.as_str()).filter(explicit)
        .or_else(|| bindings.get(&prev.block)?.language_plan.as_ref()
            .map(|plan| plan.speech_lang.effective.as_str()))
        .or_else(|| role.speech_lang.as_deref().filter(explicit))
        .or_else(|| Some(project_lang).filter(explicit));
    if language.is_some_and(|lang| !lang.eq_ignore_ascii_case(&prev.speech_lang)) {
        return false;
    }
    [&prev.block, &snap.block_id].into_iter().all(|id| {
        let state = states.get(id);
        let mood = state.and_then(|(_, mood)| *mood);
        let binding = bindings.get(id);
        let style = match binding.map(|v| v.mode) {
            Some(Mode::Off) => None,
            _ => binding.and_then(|v| v.style_rev.as_ref())
                .or_else(|| mood.and_then(|id| role.moods.get(id)))
                .or(role.default_style_rev.as_ref()),
        };
        state.map(|(scene, _)| *scene) == prev.scene_id.as_ref()
            && mood == prev.mood_id.as_ref() && style == prev.style_rev.as_ref()
            && binding.and_then(|v| v.language_plan.as_ref()).is_none_or(|language| {
                language.speech_lang.effective == prev.speech_lang
                    && language.profile == snap.language_plan.profile
            })
    })
}

#[derive(Default)]
struct Outdated {
    plans: HashSet<String>,
    languages: HashSet<String>,
}

pub(in crate::speech) struct SelectionInputs {
    plans: HashMap<String, PerformancePlan>,
}

impl LanguagePlan {
    pub(in crate::speech) fn check_block_language(
        &self, project: &str, role: Option<&str>, block: &str,
    ) -> Result<(), String> {
        if !block.is_empty() && !block.eq_ignore_ascii_case("auto")
            && !block.eq_ignore_ascii_case(&self.speech_lang.effective)
        {
            return Err("language plan does not match the block language".into());
        }
        self.check_inheritance(project, role)
    }

    pub(in crate::speech) fn check_inheritance(&self, project_lang: &str, role_lang: Option<&str>) -> Result<(), String> {
        let speech = &self.speech_lang;
        let resolved = |value: &Language| {
            let tag = &value.effective;
            value.source != LanguageSource::Unknown
                && !tag.eq_ignore_ascii_case("auto") && !tag.eq_ignore_ascii_case("und")
                && tag.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
        };
        if !resolved(speech) || self.segments.iter().any(|segment| !resolved(&segment.speech_lang)) {
            return Err("unresolved speech language".into());
        }
        if (speech.source == LanguageSource::Character && role_lang.is_none())
            || (speech.source != LanguageSource::Block
                && role_lang.is_some_and(|tag| tag != speech.effective))
            || self.segments.iter().any(|segment| {
                segment.speech_lang.source == LanguageSource::Character
                    && role_lang != Some(segment.speech_lang.effective.as_str())
            })
        {
            return Err("language plan does not match the character".into());
        }
        let project_lang = (!project_lang.is_empty() && !project_lang.eq_ignore_ascii_case("auto"))
            .then_some(project_lang);
        let inherited = role_lang.or(project_lang).unwrap_or(&self.source_lang.effective);
        if speech.source != LanguageSource::Block && speech.effective != inherited {
            return Err("language plan does not match the inherited speech language".into());
        }
        for segment in &self.segments {
            let lang = &segment.speech_lang;
            let expected = match lang.source {
                LanguageSource::Project => project_lang.unwrap_or(&self.source_lang.effective),
                LanguageSource::Legacy => &self.source_lang.effective,
                _ => continue,
            };
            if lang.effective != expected {
                return Err("segment does not match the inherited speech language".into());
            }
        }
        Ok(())
    }
}

impl PerformancePlan {
    pub(in crate::speech) fn check_current_binding(&self, binding: &BlockBinding) -> Result<(), String> {
        if binding.mode == Mode::Explicit && binding.sample.as_ref()
            .is_some_and(|selected| self.sample.as_ref() != Some(selected))
        {
            return Err("plan does not match the current sample binding".into());
        }
        if binding.language_plan.as_ref().is_some_and(|language| language != &self.snapshot.language_plan) {
            return Err("plan does not match the current language binding".into());
        }
        if binding.reference_mode.is_some_and(|mode| mode != self.snapshot.reference_mode) {
            return Err("plan does not match the current reference mode".into());
        }
        Ok(())
    }
}

impl SpeechProject {
    pub(in crate::speech) fn selection_inputs(&self) -> Option<SelectionInputs> {
        let doc = self.performance.as_ref()?;
        let retained: HashSet<_> = doc.takes.iter().flatten().map(|t| &t.plan_id).collect();
        let plans: HashMap<_, _> = doc.plans.as_ref()?.iter().filter(|p| {
            !retained.contains(&p.id) && p.voice_kind == VoiceKind::Clone
                && matches!(p.snapshot.transition.source, Source::Continuation | Source::Library)
        }).map(|p| (p.id.clone(), p.clone())).collect();
        (!plans.is_empty()).then_some(SelectionInputs { plans })
    }

    pub(in crate::speech) fn validate_provisional_transitions(
        &self, before: Option<&SelectionInputs>,
    ) -> Result<(), String> {
        let Some(doc) = &self.performance else { return Ok(()) };
        let pending: HashSet<_> = self.blocks().filter(|block| {
            block.takes.iter().any(|take| Some(take.n) == block.active && provisional(take))
        }).map(|block| &block.id).collect();
        if pending.is_empty() { return Ok(()); }
        let retained: HashSet<_> = doc.takes.iter().flatten().map(|take| &take.plan_id).collect();
        for plan in doc.plans.iter().flatten() {
            let link = &plan.snapshot.transition;
            if retained.contains(&plan.id) || link.mode != LinkMode::Automatic
                || !link.previous.as_ref().is_some_and(|previous| pending.contains(&previous.block))
            {
                continue;
            }
            // While recognition owns the selection, only a previously verified link
            // can identify what was selected before the provisional recording.
            if !before.and_then(|prior| prior.plans.get(&plan.id)).is_some_and(|old| {
                old.snapshot.block_id == plan.snapshot.block_id && old.snapshot.transition == *link
            }) {
                return Err("invalid automatic continuation source during recording".into());
            }
        }
        Ok(())
    }

    // A new selection can invalidate a cached plan, never the recipe of a recorded take.
    pub(in crate::speech) fn reconcile_selection(&mut self, before: Option<SelectionInputs>) {
        let Some(before) = before else { return };
        let Some(doc) = &self.performance else { return };
        // Imported, recorded plans keep their original project ID. Only live
        // plans participate in selection; storage verifies the history receipt.
        let Some(prior) = before.plans.values().next() else { return };
        let mut ids = HashSet::new();
        let retained: HashSet<_> = doc.takes.iter().flatten().map(|t| &t.plan_id).collect();
        if doc.plans.iter().flatten().any(|plan| {
            !ids.insert(&plan.id) || (!retained.contains(&plan.id)
                && plan.snapshot.project_id != prior.snapshot.project_id)
        }) {
            return;
        }
        let blocks: HashMap<_, _> = self.blocks().map(|b| (&b.id, b)).collect();
        let continuations = std::cell::OnceCell::new();
        let limit = self.continuation_limit();
        let mut stale = HashSet::new();
        for plan in doc.plans.iter().flatten() {
            if retained.contains(&plan.id) || before.plans.get(&plan.id) != Some(plan) {
                continue;
            }
            let Some(block) = blocks.get(&plan.snapshot.block_id) else { continue };
            let reading = &plan.snapshot.reading;
            if [&reading.original, &reading.selected].iter().any(|r| {
                self.reading_revisions.get(&format!("{}@{}", r.id, r.rev))
                    .is_none_or(|text| digest(text) != r.digest)
            }) {
                continue;
            }
            // The verified transition is the previous effective source. An intervening
            // line can change it even if no block's active number has changed.
            let previous = plan.snapshot.transition.previous.as_ref().map(|p| (p.block.as_str(), p.take));
            let selected = self.effective_predecessor(block, plan, &continuations, limit);
            if previous != selected {
                stale.insert(plan.id.clone());
            }
        }
        if !stale.is_empty() {
            if self.queued_performance.is_none() {
                let Ok(prior) = super::super::storage::performance_digest(self) else { return };
                self.queued_performance = Some(super::QueuedPerformance::new(prior));
            }
            self.remove_current_plans(&stale);
        }
    }

    pub(in crate::speech) fn remove_current_plans(&mut self, stale: &HashSet<String>) {
        if stale.is_empty() { return; }
        let doc = self.performance.as_mut().unwrap();
        let plans = doc.plans.as_mut().unwrap();
        let mut unused = HashSet::new();
        let key = |r: &TextRevision| format!("{}@{}", r.id, r.rev);
        plans.retain(|plan| {
            if !stale.contains(&plan.id) { return true; }
            let reading = &plan.snapshot.reading;
            unused.extend([key(&reading.original), key(&reading.selected)]);
            false
        });
        if plans.is_empty() { doc.plans = None; }
        self.release_readings(unused);
    }

    pub(in crate::speech) fn release_readings(&mut self, mut unused: HashSet<String>) {
        let doc = self.performance.as_ref().expect("reading owner");
        let key = |r: &TextRevision| format!("{}@{}", r.id, r.rev);
        for reading in doc.bindings.iter().flatten().filter_map(|b| b.reading.as_ref())
            .chain(doc.plans.iter().flatten().map(|p| &p.snapshot.reading))
        {
            unused.remove(&key(&reading.original));
            unused.remove(&key(&reading.selected));
        }
        for sample in doc.samples.iter().flatten().filter_map(|s| s.reading.as_ref()) {
            unused.remove(&key(sample));
        }
        for id in unused { self.reading_revisions.remove(&id); }
    }

    pub(super) fn continuation_limit(&self) -> f64 {
        self.attached_root.as_deref().map(crate::app::models_root)
            .as_deref().map_or(12.0, super::super::jobs::ref_limit)
    }

    pub(super) fn effective_predecessor<'a>(
        &'a self, b: &Block, plan: &PerformancePlan,
        continuations: &std::cell::OnceCell<HashMap<&'a str, (&'a Block, &'a super::Take)>>,
        limit: f64,
    ) -> Option<(&'a str, u32)> {
        if !self.settings.continuation || b.own_ref.is_some()
            || !crate::engines::get(self.engine_of(b)).is_some_and(|engine| engine.continuation)
        {
            return None;
        }
        let (source, selected) = continuations.get_or_init(|| super::continuation_index(self))
            .get(b.id.as_str()).copied()?;
        let take = if provisional(selected) {
            let previous = plan.snapshot.transition.previous.as_ref()?;
            if source.id != previous.block { return None; }
            source.takes.iter().find(|t| t.n == previous.take)?
        } else {
            selected
        };
        (take.duration > 0.5 && take.duration <= limit + 0.5).then_some((source.id.as_str(), take.n))
    }

    pub(super) fn current_predecessor<'a>(
        &'a self,
        plan: &PerformancePlan,
        (chapter, index, b): (&String, usize, &Block),
        (prior_chapter, prior_index, previous): (&String, usize, &Block),
        continuations: &std::cell::OnceCell<HashMap<&'a str, (&'a Block, &'a super::Take)>>,
        limit: f64,
    ) -> Result<(), String> {
        let link = &plan.snapshot.transition;
        let Some(prev) = &link.previous else { return Ok(()) };
        if link.mode == LinkMode::Automatic {
            if plan.voice_kind != VoiceKind::Clone || self.engine_of(b) != plan.engine
                || self.effective_predecessor(b, plan, continuations, limit) != Some((prev.block.as_str(), prev.take))
            {
                return Err("invalid automatic continuation source".into());
            }
        }
        if link.mode == LinkMode::Live
            && (prior_chapter != chapter || prior_index.checked_add(1) != Some(index)
                || previous.hidden || b.hidden || previous.speaker != b.speaker
                || self.voice_of(previous) != self.voice_of(b))
        {
            return Err("incompatible live predecessor".into());
        }
        Ok(())
    }

    pub(in crate::speech) fn reading_dictionary(
        &self, repo_root: Option<&std::path::Path>,
    ) -> Result<(std::sync::Arc<crate::text::pron_dict::Compiled>, HashMap<String, usize>), String> {
        use crate::text::pron_dict;
        let mut compiled = match repo_root {
            Some(root) => pron_dict::compiled_with_global(root, &self.dictionary)?,
            None => pron_dict::compiled(&self.dictionary),
        };
        // Entry IDs are unique per dictionary, not across the two scopes.
        let mut ids = HashSet::new();
        if compiled.slots.iter().any(|slot| !ids.insert(&slot.entry.id)) {
            let entries: Vec<_> = compiled.slots.iter().enumerate().map(|(i, slot)| {
                let mut entry = slot.entry.clone();
                entry.id = i.to_string();
                entry
            }).collect();
            compiled = pron_dict::compiled(&entries);
        }
        let indices: HashMap<_, _> = compiled.slots.iter().enumerate()
            .map(|(i, slot)| (slot.entry.id.clone(), i)).collect();
        Ok((compiled, indices))
    }

    fn check_language(
        &self,
        language: &LanguagePlan,
        text: &str,
        reading: &Reading,
        current: Option<(&Block, &crate::text::pron_dict::Compiled, &HashMap<String, usize>)>,
    ) -> Result<(), String> {
        let permitted = self.reading_boundaries(language, text, current, !language.segments.is_empty())?;
        language.check(text, reading, &permitted).map_err(|e| format!("language plan: {e:?}"))
    }

    pub(in crate::speech) fn reading_boundaries<'a>(
        &self,
        language: &LanguagePlan,
        text: &'a str,
        current: Option<(&Block, &crate::text::pron_dict::Compiled, &HashMap<String, usize>)>,
        protect_units: bool,
    ) -> Result<impl Fn(u32) -> bool + 'a, String> {
        use crate::text::{markup, pron_dict};
        use std::sync::LazyLock;
        use regex::Regex;

        static UNITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!(
            r"\r\n|\p{Regional_Indicator}{2}|\p{Nd}+(?:[.,:/-]\p{Nd}+)*|",
            r"\[[^\[\]\n]+\]|【[^【】\n]+】|",
            r"\p{gcb=L}*(?:\p{gcb=LV}|\p{gcb=V})\p{gcb=V}*\p{gcb=T}*|",
            r"\p{gcb=L}*\p{gcb=LVT}\p{gcb=T}*|\p{gcb=L}+|\p{gcb=T}+"
        )).expect("indivisible language units"));
        static JOIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(
            r"(?s:.[\p{gcb=Extend}\p{gcb=SpacingMark}\p{gcb=ZWJ}]|\p{gcb=Prepend}.)"
        ).expect("grapheme continuation"));
        static PICTOGRAPHIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(
            r"\p{Extended_Pictographic}(?:\p{gcb=Extend}*\p{gcb=ZWJ}\p{Extended_Pictographic})+"
        ).expect("pictographic joiner sequence"));
        // GB9c: a linker may have extending marks on either side, including a joiner.
        static CONJUNCT: LazyLock<Regex> = LazyLock::new(|| {
            let consonant = concat!(
                r"[\u0915-\u0939\u0958-\u095F\u0978-\u097F",
                r"\u0995-\u09A8\u09AA-\u09B0\u09B2\u09B6-\u09B9\u09DC-\u09DD\u09DF\u09F0-\u09F1",
                r"\u0A95-\u0AA8\u0AAA-\u0AB0\u0AB2-\u0AB3\u0AB5-\u0AB9\u0AF9",
                r"\u0B15-\u0B28\u0B2A-\u0B30\u0B32-\u0B33\u0B35-\u0B39\u0B5C-\u0B5D\u0B5F\u0B71",
                r"\u0C15-\u0C28\u0C2A-\u0C39\u0C58-\u0C5A\u0D15-\u0D3A]"
            );
            let extend = r"[[\p{gcb=Extend}\p{gcb=ZWJ}]--[\u200C]]*";
            let linker = r"[\u094D\u09CD\u0ACD\u0B4D\u0C4D\u0D4D]";
            Regex::new(&format!("{consonant}(?:{extend}{linker}{extend}{consonant})+"))
                .expect("Indic conjunct")
        });
        let boundaries: Vec<_> = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
        let mut allowed = vec![true; boundaries.len()];
        if protect_units {
            let mut protect = |start: usize, end: usize| {
                if start < end {
                    let first = boundaries.partition_point(|&i| i <= start);
                    let last = boundaries.partition_point(|&i| i < end);
                    allowed[first..last].fill(false);
                }
            };
            static SSML: LazyLock<Regex> = LazyLock::new(|| Regex::new(
                r"(?i)</?(?:speak|p|s|prosody|say-as|voice|lang|mark|audio|break|sub)\b[^>]*>"
            ).expect("SSML tags"));
            for pattern in [&*UNITS, &*CONJUNCT, &*PICTOGRAPHIC, &*markup::PAUSE, &*markup::PHONEMES, &*markup::ANGLE, &*SSML, &*markup::STRESS, &*markup::ACCENT] {
                for span in pattern.find_iter(text) {
                    protect(span.start(), span.end());
                }
            }
            // Historical groups are frozen in the plan's range map, not today's dictionary.
            if let Some((owner, dictionary, indices)) = current {
                let voice = self.voice_of(owner);
                let scope = pron_dict::Scope {
                    lang: &language.speech_lang.effective, voice: voice.as_deref(), engine: self.engine_of(owner),
                };
                let (markup, ssml) = speech_text::ssml::to_markup(text);
                let applied = pron_dict::apply_compiled(&markup, dictionary, &scope, false);
                if !applied.broken.is_empty() {
                    return Err("invalid pronunciation group pattern".into());
                }
                let offsets = if markup != text && !applied.hits.is_empty() {
                    Some(pronunciation_offsets(text, &markup, &ssml)?)
                } else {
                    None
                };
                let text = markup.as_str();
                // Hits carry no offsets. Replay only winning rules over the remaining source spans,
                // preserving the same regex anchors even when a word occurs more than once.
                let mut free = Vec::new();
                let mut start = 0;
                for tag in crate::text::stress::MARKUP.find_iter(text) {
                    if start < tag.start() {
                        free.push(start..tag.start());
                    }
                    start = tag.end();
                }
                if start < text.len() {
                    free.push(start..text.len());
                }
                let mut hits = applied.hits.iter().peekable();
                while let Some(&hit) = hits.peek() {
                    let index = indices.get(&hit.id).ok_or("missing pronunciation rule")?;
                    let re = dictionary.slots[*index].regex().as_ref().map_err(|_| "invalid pronunciation rule")?;
                    let mut next = Vec::new();
                    let before = hits.len();
                    for range in free {
                        let mut cursor = range.start;
                        for captures in re.captures_iter(&text[range.clone()]) {
                            let captures = captures.map_err(|_| "invalid pronunciation match")?;
                            let span = captures.get(0).ok_or("missing pronunciation match")?;
                            if span.as_str().is_empty() {
                                continue;
                            }
                            if hits.next().is_none_or(|actual| actual.id != hit.id || actual.from != span.as_str()) {
                                return Err("inconsistent pronunciation group".into());
                            }
                            let from = range.start + span.start();
                            if cursor < from {
                                next.push(cursor..from);
                            }
                            cursor = range.start + span.end();
                            if let Some(map) = &offsets {
                                protect(map[from].0, map[cursor - 1].1);
                            } else {
                                protect(from, cursor);
                            }
                        }
                        if cursor < range.end {
                            next.push(cursor..range.end);
                        }
                    }
                    if hits.len() == before {
                        return Err("unresolved pronunciation group".into());
                    }
                    free = next;
                }
            }
        }
        Ok(move |i: u32| {
            let Some(&offset) = boundaries.get(i as usize) else { return false };
            if !allowed[i as usize] {
                return false;
            }
            let left = text[..offset].char_indices().next_back();
            let right = text[offset..].chars().next();
            match (left, right) {
                (Some((start, _)), Some(c)) => !JOIN.is_match(&text[start..offset + c.len_utf8()]),
                _ => true,
            }
        })
    }

    pub(in crate::speech) fn local_language_conflict(&self, id: &str) -> bool {
        let Some(binding) = self.performance.iter().flat_map(|d| d.bindings.iter().flatten())
            .find(|b| b.block_id == id) else { return false };
        let (Some(language), Some(reading)) = (&binding.language_plan, &binding.reading) else { return false };
        if language.segments.is_empty() { return false; }
        let Some(owner) = self.blocks().find(|b| b.id == id) else { return false };
        let key = format!("{}@{}", reading.selected.id, reading.selected.rev);
        let Some(text) = self.reading_revisions.get(&key) else { return false };
        let local = crate::text::pron_dict::compiled(&self.dictionary);
        let indices = local.slots.iter().enumerate().map(|(i, slot)| (slot.entry.id.clone(), i)).collect();
        self.check_language(language, text, reading, Some((owner, local.as_ref(), &indices))).is_err()
    }

    pub(in crate::speech) fn validate_performance_pid(&self, pid: &str) -> Result<(), String> {
        if let Some(doc) = &self.performance {
            if doc.plans.iter().flatten().any(|plan| plan.snapshot.project_id != pid) {
                return Err("performance: plan belongs to a different project".into());
            }
        }
        Ok(())
    }

    pub(in crate::speech) fn validate_performance(&self) -> Result<(), String> {
        let root = self.attached_root.as_deref();
        self.validate_performance_in(root, root.map(crate::app::models_root).as_deref())
    }

    pub(in crate::speech) fn validate_performance_in(
        &self, repo_root: Option<&std::path::Path>, models_root: Option<&std::path::Path>,
    ) -> Result<(), String> {
        let Some(doc) = self.performance.as_ref().filter(|p| !p.is_empty()) else {
            return if self.reading_revisions.is_empty() {
                Ok(())
            } else {
                Err("reading_revisions without performance".into())
            };
        };
        self.check_document(doc, repo_root, models_root, None).map_err(|e| format!("performance: {e}"))
    }

    // A saved recipe may have been derived under another supported reference limit
    // or global dictionary. Verify the entire document before evicting such recipes.
    pub(in crate::speech) fn refresh_loaded_plans(&mut self) -> Result<(), String> {
        let Some(doc) = self.performance.as_ref().filter(|d| !d.is_empty()) else {
            return self.validate_performance();
        };
        let root = self.attached_root.as_deref();
        let mut stale = Outdated::default();
        self.check_document(doc, root, root.map(crate::app::models_root).as_deref(), Some(&mut stale))
            .map_err(|e| format!("performance: {e}"))?;
        if !stale.plans.is_empty() || !stale.languages.is_empty() {
            for binding in self.performance.as_mut().unwrap().bindings.iter_mut().flatten() {
                if stale.languages.contains(&binding.block_id) {
                    self.suspended_language_blocks.push(binding.block_id.clone());
                    self.suspended_languages.push(binding.clone());
                    binding.language_plan = None;
                }
            }
            self.remove_current_plans(&stale.plans);
            self.validate_performance()?;
        }
        Ok(())
    }

    fn check_document(
        &self, doc: &Performance, repo_root: Option<&std::path::Path>, models_root: Option<&std::path::Path>,
        mut stale: Option<&mut Outdated>,
    ) -> Result<(), String> {
        for key in self.reading_revisions.keys() {
            let (id, _) = key.rsplit_once('@').ok_or("invalid reading revision key")?;
            if id.trim().is_empty() || matches!(id, "." | "..")
                || id.contains(['/', '\\', ':']) || id.chars().any(char::is_control)
            {
                return Err("invalid reading revision identifier".into());
            }
        }
        // In-memory edits bypass DTO deserializers; non-finite floats would otherwise become null.
        let wire = serde_json::to_value(doc).map_err(|e| e.to_string())?;
        serde_json::from_value::<Performance>(wire).map_err(|_| "invalid performance V1 field")?;

        let mut chapters = HashMap::new();
        let mut blocks = HashMap::new();
        let mut speakers = HashSet::new();
        for chapter in &self.chapters {
            if chapters.insert(&chapter.id, &chapter.blocks).is_some() {
                return Err("ambiguous chapter".to_string());
            }
            for (i, block) in chapter.blocks.iter().enumerate() {
                if blocks.insert(block.id.as_str(), (&chapter.id, i, block)).is_some() {
                    return Err("ambiguous block".to_string());
                }
                speakers.insert(&block.speaker);
            }
        }
        let block = |id: &str| blocks.get(id).map(|v| v.2).ok_or_else(|| "missing block".to_string());
        fn take(b: &Block, n: u32) -> Result<&super::Take, String> {
            let mut matches = b.takes.iter().filter(|t| t.n == n);
            match (matches.next(), matches.next()) {
                (Some(recording), None) if recording.pending_recording.is_some() => {
                    Err("performance cannot reference a pending recording".into())
                }
                (Some(recording), None) => Ok(recording),
                _ => Err("missing or ambiguous take".into()),
            }
        }

        let mut styles = HashSet::new();
        for style in doc.styles.iter().flatten() {
            if !styles.insert(format!("{}@{}", style.id, style.rev)) {
                return Err("duplicate style".to_string());
            }
            check_features(&style.features)?;
        }
        let style = |key: &String| {
            if !styles.contains(key) {
                return Err("missing style".to_string());
            }
            Ok(())
        };
        let mut roles = HashMap::new();
        let mut named = HashMap::new();
        for role in doc.characters.iter().flatten() {
            if roles.insert(&role.id, role).is_some() || named.insert(&role.speaker, role).is_some()
                || !(speakers.contains(&role.speaker) || self.cast.contains_key(&role.speaker)
                    || self.characters.contains_key(&role.speaker))
            {
                return Err("duplicate or unknown character".to_string());
            }
            for key in role.default_style_rev.iter().chain(role.moods.values()) {
                style(key)?;
            }
            for calibration in &role.calibrations {
                check_features(&calibration.features)?;
            }
        }
        let character = |id: &String, current: Option<&Block>, mood: &Option<String>| {
            let role = roles.get(id).ok_or_else(|| "missing character".to_string())?;
            if current.is_some_and(|b| role.speaker != b.speaker)
                || mood.as_ref().is_some_and(|m| !role.moods.contains_key(m))
            {
                return Err("character or mood mismatch".to_string());
            }
            Ok(())
        };
        let mut scenes = HashMap::new();
        let mut scene_states = HashMap::new();
        let mut transitions = HashSet::new();
        let mut occupied = HashSet::new();
        for scene in doc.scenes.iter().flatten() {
            let index = |id: &str| blocks.get(id)
                .filter(|v| v.0 == &scene.chapter).map(|v| v.1);
            let (Some(first), Some(last)) = (index(&scene.first_block), index(&scene.last_block)) else {
                return Err("missing scene boundaries".to_string());
            };
            if first > last || scenes.insert(&scene.id, (&scene.chapter, first..=last)).is_some() {
                return Err("invalid or duplicate scene".to_string());
            }
            for ids in [&scene.participants, &scene.addressees] {
                let mut seen = HashSet::new();
                for id in ids {
                    if !roles.contains_key(id) || !seen.insert(id) {
                        return Err("unknown or duplicate scene character".to_string());
                    }
                }
            }
            if (first..=last).any(|i| !occupied.insert((&scene.chapter, i))) {
                return Err("overlapping scene".to_string());
            }
            let lines = &chapters[&scene.chapter][first..=last];
            if lines[0].hidden || lines[lines.len() - 1].hidden {
                return Err("hidden scene endpoint".into());
            }
            let participants: HashSet<_> = scene.participants.iter().map(|id| &roles[id].speaker).collect();
            if lines.iter().any(|b| !b.hidden && !participants.contains(&b.speaker)) {
                return Err("scene speaker is not a participant".into());
            }
            if scene.transitions.iter().any(|id| !transitions.insert((&scene.chapter, id))) {
                return Err("duplicate transition".to_string());
            }
            let mut marks = HashSet::new();
            if scene.tempo_marks.iter().any(|id| !marks.insert(id)) {
                return Err("duplicate scene tempo mark".into());
            }
            // Preview's tempo IDs belong to individual blocks; V1 has no persisted block tempo registry.
            if !marks.is_empty() {
                return Err("unresolved scene tempo mark".into());
            }
            scene.check_transitions(index).map_err(|e| format!("scene: {e:?}"))?;
            let mut changes = HashMap::new();
            for change in &scene.changes {
                if !index(&change.block_id).is_some_and(|i| (first..=last).contains(&i))
                    || !scene.participants.contains(&change.character_id)
                    || change.reset == change.mood_id.is_some()
                    || block(&change.block_id)?.hidden
                    || changes.insert(&change.block_id, change).is_some()
                {
                    return Err("invalid scene change".to_string());
                }
                character(&change.character_id, Some(block(&change.block_id)?), &change.mood_id)?;
            }
            let mut starts = HashSet::new();
            for detail in scene.transition_details.iter().flatten() {
                if changes.get(&detail.block_id).is_none_or(|change| change.reset)
                    || !starts.insert(&detail.block_id)
                    || block(detail.until_block.as_ref().unwrap_or(&scene.last_block))?.hidden
                {
                    return Err("invalid scene transition".to_string());
                }
            }
            collect_scene_states(&mut scene_states, scene, lines, &roles, &changes);
        }

        let mut used = HashSet::new();
        let mut revision = |r: &TextRevision| {
            let key = format!("{}@{}", r.id, r.rev);
            let text = self.reading_revisions.get(&key).ok_or_else(|| "missing reading".to_string())?;
            if digest(text) != r.digest {
                return Err("reading digest mismatch".to_string());
            }
            used.insert(key);
            Ok(text.as_str())
        };
        let mut samples = HashMap::new();
        for sample in doc.samples.iter().flatten() {
            if samples.insert(&sample.id, sample).is_some() {
                return Err("duplicate sample".to_string());
            }
            sample.check().map_err(|e| format!("sample: {e:?}"))?;
        }
        let sample = |r: &SampleRef| samples.get(&r.id).copied()
            .filter(|s| s.purpose == r.purpose).ok_or_else(|| "invalid sample reference".to_string());
        let dictionary = std::cell::OnceCell::new();
        let local_dictionary = std::cell::OnceCell::new();
        let loading = stale.is_some();
        let mut outdated_languages = HashSet::new();
        let mut reading = |r: &Reading, owner: &Block, current: bool, language: Option<&LanguagePlan>| {
            let mut outdated = false;
            let original = revision(&r.original)?;
            let selected = revision(&r.selected)?;
            if r.original.id != owner.id || (current && owner.text != original)
                || (blocks.contains_key(r.selected.id.as_str()) && r.selected.id != owner.id)
                || (r.original != r.selected && !r.approved)
                || (r.requires_translation && r.original == r.selected)
            {
                return Err("invalid reading".to_string());
            }
            if let Some(language) = language {
                if current {
                    let role_lang = named.get(&owner.speaker).and_then(|role| role.speech_lang.as_deref());
                    language.check_block_language(&self.settings.lang, role_lang, &owner.lang)?;
                }
                let scope = if current && !language.segments.is_empty() {
                    let (compiled, indices) = dictionary.get_or_init(|| self.reading_dictionary(repo_root))
                        .as_ref().map_err(Clone::clone)?;
                    Some((owner, compiled.as_ref(), indices))
                } else {
                    None
                };
                if let Err(error) = self.check_language(language, selected, r, scope) {
                    if !loading || scope.is_none() || repo_root.is_none() {
                        return Err(error);
                    }
                    let (local, indices) = local_dictionary.get_or_init(|| {
                        let local = crate::text::pron_dict::compiled(&self.dictionary);
                        let indices = local.slots.iter().enumerate()
                            .map(|(i, slot)| (slot.entry.id.clone(), i)).collect::<HashMap<_, _>>();
                        (local, indices)
                    });
                    self.check_language(language, selected, r, Some((owner, local.as_ref(), indices)))?;
                    outdated = true;
                }
            }
            Ok((original, selected, outdated))
        };
        let mut bindings = HashMap::new();
        for binding in doc.bindings.iter().flatten() {
            let b = block(&binding.block_id)?;
            if bindings.insert(&b.id, binding).is_some() {
                return Err("duplicate binding".to_string());
            }
            if let Some(key) = &binding.style_rev {
                style(key)?;
            }
            let text = match &binding.reading {
                Some(r) => {
                    let (_, text, outdated) = reading(r, b, true, binding.language_plan.as_ref())?;
                    if outdated { outdated_languages.insert(b.id.clone()); }
                    text
                }
                None if binding.language_plan.is_some() => return Err("missing reading".to_string()),
                None => &b.text,
            };
            if let Some(reference) = &binding.sample {
                if let Some(r) = &sample(reference)?.reading {
                    if binding.reading.as_ref().map_or_else(|| r.id != b.id || r.digest != digest(text), |v| &v.selected != r) {
                        return Err("sample reading mismatch".to_string());
                    }
                }
            }
            let mut end = 0;
            for focus in binding.focus.iter().flatten() {
                if focus.from < end || focus.check(text).is_err() {
                    return Err("invalid focus".to_string());
                }
                end = focus.to;
            }
            let length = text.chars().count();
            let mut last = None;
            for pause in binding.pauses.iter().flatten() {
                if pause.after as usize > length || last.is_some_and(|n| n >= pause.after) {
                    return Err("invalid pause".to_string());
                }
                last = Some(pause.after);
            }
        }

        let mut history = HashMap::new();
        let mut retained = HashMap::new();
        for entry in doc.takes.iter().flatten() {
            let owner = block(&entry.block_id)?;
            let recording = take(owner, entry.take)?;
            let source = if recording.text.is_empty() { &owner.text } else { &recording.text };
            if retained.insert((&entry.plan_id, &entry.block_id), source).is_some_and(|old| old != source) {
                return Err("conflicting historical originals".into());
            }
            if history.insert((&entry.block_id, entry.take), entry).is_some() {
                return Err("duplicate take history".to_string());
            }
        }
        let mut plans = HashMap::new();
        for plan in doc.plans.iter().flatten() {
            if plans.insert(&plan.id, &plan.snapshot).is_some() {
                return Err("duplicate plan".to_string());
            }
        }
        let mut dependencies = HashMap::new();
        for entry in history.values() {
            let Some(snap) = plans.get(&entry.plan_id).filter(|snap| snap.block_id == entry.block_id) else {
                return Err("invalid take history".to_string());
            };
            if let Some(parent) = snap.transition.previous.as_ref()
                .and_then(|prev| history.get(&(&prev.block, prev.take)))
            {
                dependencies.insert(&entry.plan_id, &parent.plan_id);
            }
        }
        // Retained plans may move in the book, but each predecessor must have existed first.
        let mut checked = HashSet::<&String>::new();
        for &start in dependencies.keys() {
            let mut path = HashSet::new();
            let mut current = start;
            while !checked.contains(current) {
                let Some(&next) = dependencies.get(current) else { break };
                if !path.insert(current) {
                    return Err("cyclic recording history".into());
                }
                current = next;
            }
            checked.extend(path);
        }
        let continuations = std::cell::OnceCell::new();
        let limit = std::cell::OnceCell::new();
        let reference_limit = || *limit.get_or_init(|| models_root.map_or(12.0, super::super::jobs::ref_limit));
        for plan in doc.plans.iter().flatten() {
            let snap = &plan.snapshot;
            let b = block(&snap.block_id)?;
            let source = plan.sample.as_ref().map(sample).transpose()?;
            let recorded = retained.get(&(&plan.id, &b.id));
            let historical = recorded.is_some();
            check_stored_plan(plan, source, historical)
                .map_err(|e| format!("plan: {e:?}"))?;
            if let Some(&source_text) = recorded {
                let original = &snap.reading.original;
                let key = format!("{}@{}", original.id, original.rev);
                let text = self.reading_revisions.get(&key).ok_or("missing historical reading")?;
                if original.id != b.id || text != source_text {
                    return Err("unverified historical original".into());
                }
            } else {
                let authorized = bindings.get(&b.id).and_then(|binding| binding.reading.as_ref());
                let matches = match authorized {
                    Some(r) => r == &snap.reading,
                    None => snap.reading.original.id == b.id && snap.reading.original == snap.reading.selected,
                };
                if !matches {
                    return Err("plan does not match the current reading".into());
                }
            }
            if !historical && snap.transition.source == Source::OwnRef {
                let voice = self.voice_of(b);
                let clones = crate::engines::get(self.engine_of(b)).is_some_and(|engine| {
                    engine.id == plan.engine && engine.clone != "none"
                        && (engine.presets.is_empty() || voice.as_deref().is_some_and(|id| {
                            !engine.presets.iter().any(|preset| preset.id == id)
                        }))
                });
                if plan.voice_kind != VoiceKind::Clone || !clones {
                    return Err("own recording requires a clone voice".into());
                }
                let asset = b.own_ref.as_ref().filter(|asset| {
                    !asset.file.trim().is_empty() && super::super::naming::safe_file(&asset.file)
                }).ok_or("invalid own recording reference")?;
                if let Some(policy) = &plan.reference_policy {
                    if asset.whole || policy.effective == Effective::InContext {
                        let prepared = prepare_reference(
                            &plan.engine, plan.voice_kind, Some(policy.requested), Some(asset.text.trim()),
                        ).map_err(|_| "invalid own recording transcript")?
                            .ok_or("inapplicable own recording policy")?;
                        policy.check(&prepared, &policy.audio).map_err(|_| "own recording transcript mismatch")?;
                    }
                }
            }
            if !historical && plan.voice_kind == VoiceKind::Clone && b.own_ref.is_some()
                && snap.transition.source == Source::Library
            {
                return Err("clone plan bypasses the block's own recording".into());
            }
            if !historical && plan.voice_kind == VoiceKind::Clone && snap.transition.source == Source::Library
                && self.settings.continuation
                && self.effective_predecessor(b, plan, &continuations, reference_limit()).is_some()
            {
                if let Some(evict) = stale.as_deref_mut().filter(|_| {
                    self.effective_predecessor(b, plan, &continuations, 4.0).is_none()
                }) {
                    evict.plans.insert(plan.id.clone());
                } else {
                    return Err("clone plan bypasses automatic continuation".into());
                }
            }
            // Diagnose an invalid inherited language before comparing the recipe to a block override.
            let (original, selected, outdated) = reading(&snap.reading, b, !historical, Some(&snap.language_plan))?;
            if !historical {
                if let Some(binding) = bindings.get(&b.id) {
                    plan.check_current_binding(binding)?;
                }
            }
            if outdated {
                if let Some(evict) = stale.as_deref_mut() {
                    evict.plans.insert(plan.id.clone());
                    evict.languages.insert(b.id.clone());
                }
            }
            check_map(plan, original, selected)?;
            let selection = &snap.selected;
            for n in [selection.active, selection.approved, selection.pinned].into_iter().flatten() {
                take(b, n)?;
            }
            if let Some(id) = &snap.transition.style_source {
                if !samples.contains_key(id) {
                    return Err("missing style source".to_string());
                }
            }
            if let Some(prev) = &snap.transition.previous {
                let previous = block(&prev.block)?;
                let recording = take(previous, prev.take)?;
                // Zero is the default for legacy takes with no measured duration.
                if !recording.duration.is_finite() || recording.duration < 0.0
                    || (recording.duration > 0.0
                        && f64::from(prev.audio.to) > (recording.duration * f64::from(prev.audio.sample_rate)).round())
                {
                    return Err("previous audio exceeds the recorded take".into());
                }
                if let Some(entry) = history.get(&(&prev.block, prev.take)) {
                    if entry.recipe_hash != prev.recipe_hash {
                        return Err("previous recipe mismatch".to_string());
                    }
                    let recorded = plans[&entry.plan_id];
                    if prev.voice_fingerprint != recorded.voice_fingerprint
                        || prev.speech_lang != recorded.language_plan.speech_lang.effective
                        || prev.profile != recorded.language_plan.profile.id
                        || (snap.transition.mode == LinkMode::Live
                            && recorded.language_plan.profile != snap.language_plan.profile)
                    {
                        return Err("previous metadata differs from recorded plan".into());
                    }
                } else if snap.transition.mode == LinkMode::Live {
                    return Err("live predecessor has no recorded recipe".into());
                }
                if plan.reference_policy.as_ref().is_some_and(|policy| policy.audio != prev.audio) {
                    return Err("previous audio differs from reference policy".into());
                }
                if !snap.references.contains(&prev.audio.hash) {
                    return Err("previous audio missing from snapshot references".into());
                }
                character(&prev.character_id, (!historical).then_some(previous), &prev.mood_id)?;
                if !historical {
                    let check = |limit| self.current_predecessor(plan, blocks[b.id.as_str()],
                        blocks[previous.id.as_str()], &continuations, limit);
                    if let Err(error) = check(reference_limit()) {
                        let Some(evict) = stale.as_deref_mut() else { return Err(error) };
                        check(12.0)?;
                        evict.plans.insert(plan.id.clone());
                    }
                }
                if snap.transition.mode == LinkMode::Live
                    && (prev.voice_fingerprint != snap.voice_fingerprint
                        || prev.speech_lang != snap.language_plan.speech_lang.effective
                        || prev.profile != snap.language_plan.profile.id)
                {
                    return Err("incompatible live predecessor snapshot".into());
                }
                if !historical && snap.transition.mode == LinkMode::Live {
                    if !compatible_live_scene(snap, prev, roles[&prev.character_id], &scene_states, &bindings,
                        previous, &self.settings.lang) {
                        return Err("incompatible live scene state".into());
                    }
                }
                if previous.id == b.id || prev.audio.from >= prev.audio.to {
                    return Err("invalid previous take".to_string());
                }
                if let Some(key) = &prev.style_rev {
                    style(key)?;
                }
                if let Some(id) = &prev.scene_id {
                    let (chapter, i, _) = blocks[prev.block.as_str()];
                    if !scenes.get(id).is_some_and(|(c, range)| historical || (*c == chapter && range.contains(&i))) {
                        return Err("invalid previous scene".to_string());
                    }
                }
            }
        }
        if let Some(evict) = stale {
            evict.languages.extend(outdated_languages);
        }
        for sample in samples.values() {
            if let Some(r) = &sample.reading {
                let key = format!("{}@{}", r.id, r.rev);
                let text = self.reading_revisions.get(&key).ok_or_else(|| "missing reading".to_string())?;
                if digest(text) != r.digest || (!used.contains(&key)
                    && blocks.get(r.id.as_str()).is_none_or(|v| v.2.text != *text))
                {
                    return Err("unverified sample reading".to_string());
                }
                used.insert(key);
            }
        }
        if used.len() != self.reading_revisions.len() {
            return Err("unreferenced reading revision".into());
        }
        Ok(())
    }
}
