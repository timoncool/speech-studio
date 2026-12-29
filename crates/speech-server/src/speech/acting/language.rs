use super::{Block, SpeechProject};
use crate::performance::{alignment::Alignment, types::*};
use crate::speech::{preparation::reading_map, SpeechPaths};
use std::sync::LazyLock;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::speech) struct Selection {
    pub original: TextRevision,
    pub selected: TextRevision,
    pub text: String,
    pub approved: bool,
    pub requires_translation: bool,
    pub language_plan: LanguagePlan,
    pub language_confirmed: bool,
    pub focus: Option<Focus>,
}

pub(in crate::speech) struct Preview {
    pub reading: Reading,
    pub mapped: reading_map::MappedReading,
    pub range: Option<[u32; 2]>,
}

fn resolved(lang: &Language) -> bool {
    static TAG: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(concat!(
        r"(?i)^(?:x(?:-[a-z0-9]{1,8})+|(?:[a-z]{2,3}(?:-[a-z]{3}){0,3}|[a-z]{4,8})",
        r"(?:-[a-z]{4})?(?:-[a-z]{2}|-[0-9]{3})?(?:-[a-z0-9]{5,8}|-[0-9][a-z0-9]{3})*",
        r"(?:-[a-wy-z0-9](?:-[a-z0-9]{2,8})+)*(?:-x(?:-[a-z0-9]{1,8})+)?)$"
    )).expect("language tag"));
    lang.source != LanguageSource::Unknown && TAG.is_match(&lang.effective)
        && !matches!(lang.effective.to_ascii_lowercase().split('-').next(), Some("auto" | "und"))
        && (lang.selected.eq_ignore_ascii_case("auto") || TAG.is_match(&lang.selected))
}

pub(in crate::speech) fn key(r: &TextRevision) -> String {
    format!("{}@{}", r.id, r.rev)
}

impl Selection {
    pub(in crate::speech) fn prepare(
        &self, paths: &SpeechPaths, book: &SpeechProject, block: &Block,
    ) -> Result<Preview, Status> {
        let plan = &self.language_plan;
        if self.original.id != block.id || self.original.digest != digest(&block.text)
            || self.selected.digest != digest(&self.text)
            || (self.original == self.selected && block.text != self.text)
        {
            return Err(Status::Stale);
        }
        for (revision, text) in [(&self.original, &block.text), (&self.selected, &self.text)] {
            if book.reading_revisions.get(&key(revision)).is_some_and(|stored| stored != text) {
                return Err(Status::Stale);
            }
        }
        let binding = book.performance.iter().flat_map(|d| d.bindings.iter().flatten())
            .find(|b| b.block_id == block.id);
        if binding.and_then(|b| b.reading.as_ref()).is_some_and(|r| r.original != self.original) {
            return Err(Status::Stale);
        }
        let role = book.performance.iter().flat_map(|d| d.characters.iter().flatten())
            .find(|role| role.speaker == block.speaker).and_then(|role| role.speech_lang.as_deref());
        if !self.language_confirmed || self.text.trim().is_empty()
            || ![&plan.source_lang, &plan.text_lang, &plan.speech_lang].into_iter()
                .chain(plan.sample_lang.iter()).chain(plan.direction_lang.iter()).chain(plan.voice_ref_lang.iter())
                .all(resolved)
            || plan.speech_lang.source == LanguageSource::Segment
            || plan.segments.iter().any(|s| !resolved(&s.text_lang) || !resolved(&s.speech_lang)
                || (s.speech_lang.source != LanguageSource::Segment && s.speech_lang.effective != plan.speech_lang.effective))
            || plan.check_block_language(&book.settings.lang, role, &block.lang).is_err()
            || crate::engines::get(book.engine_of(block)).is_none()
        {
            return Err(Status::Inapplicable);
        }
        let mut reading = Reading {
            original: self.original.clone(), selected: self.selected.clone(), approved: self.approved,
            requires_translation: self.requires_translation, prepared_digest: self.selected.digest.clone(),
        };
        let (dictionary, indices) = book.reading_dictionary(Some(&paths.repo_root)).map_err(|_| Status::Inapplicable)?;
        let scope = Some((block, dictionary.as_ref(), &indices));
        let permitted = book.reading_boundaries(plan, &self.text, scope, true)
            .map_err(|_| Status::Inapplicable)?;
        plan.check(&self.text, &reading, &permitted)?;
        // Splitting first would hide a rule that spans the join in the other language.
        let mut checked = std::collections::HashSet::from([&plan.speech_lang.effective]);
        for segment in &plan.segments {
            if checked.insert(&segment.speech_lang.effective) {
                let mut scoped = plan.clone();
                scoped.speech_lang.clone_from(&segment.speech_lang);
                let edges = book.reading_boundaries(&scoped, &self.text, scope, true)
                    .map_err(|_| Status::Inapplicable)?;
                plan.check(&self.text, &reading, &edges)?;
            }
        }
        let prepare = |reading: &Reading| reading_map::prepare(paths, book, block, &self.text, reading, plan, &permitted)
            .map_err(|_| Status::Inapplicable);
        let mut mapped = prepare(&reading)?;
        // MAP binds the complete Reading, including the digest only known after adaptation.
        if mapped.map.ue.dst_hash != reading.prepared_digest {
            reading.prepared_digest.clone_from(&mapped.map.ue.dst_hash);
            mapped = prepare(&reading)?;
            if mapped.map.ue.dst_hash != reading.prepared_digest {
                return Err(Status::Stale);
            }
        }
        let alignment = Alignment {
            reading: &reading, plan, map: &mapped.map, source: &mapped.source,
            normalized: &mapped.normalized, stressed: &mapped.stressed, engine: &mapped.engine_text,
        };
        let range = self.focus.as_ref().map(|f| alignment.project(f, &permitted, None)).transpose()?;
        Ok(Preview { reading, mapped, range })
    }
}

impl SpeechProject {
    pub(in crate::speech) fn replace_reading(
        &mut self, block: &Block, choice: Option<(&Reading, &LanguagePlan, &str)>,
    ) -> Result<(), Status> {
        let doc = self.performance.get_or_insert_with(|| Performance {
            schema: Version, characters: None, styles: None, samples: None, scenes: None,
            bindings: None, plans: None, takes: None,
        });
        let bindings = doc.bindings.get_or_insert_with(Vec::new);
        let binding = match bindings.iter().position(|b| b.block_id == block.id) {
            Some(i) => &mut bindings[i],
            None => {
                bindings.push(BlockBinding {
                    schema: Version, block_id: block.id.clone(), mode: Mode::Inherit,
                    style_rev: None, intensity: None, intent: None, axes: None, locks: None,
                    focus: None, pauses: None, sample: None, language_plan: None,
                    reading: None, reference_mode: None,
                });
                bindings.last_mut().expect("inserted binding")
            }
        };
        let old = binding.reading.take();
        if choice.is_none() && old.is_none() {
            return Err(Status::Inapplicable);
        }
        if old.as_ref().map(|r| &r.selected) != choice.map(|(reading, _, _)| &reading.selected) {
            binding.focus = None;
            binding.pauses = None;
            if binding.sample.as_ref().is_some_and(|s| s.purpose == Purpose::Line
                && !doc.samples.iter().flatten().any(|sample| sample.id == s.id
                    && sample.reading.as_ref().is_some_and(|r| match choice {
                        Some((next, _, _)) => r == &next.selected,
                        None => r.id == block.id && r.digest == digest(&block.text),
                    })))
            {
                binding.sample = None;
            }
        }
        binding.language_plan = None;
        if let Some((reading, plan, text)) = choice {
            for (revision, value) in [(&reading.original, block.text.as_str()), (&reading.selected, text)] {
                if self.reading_revisions.get(&key(revision)).is_some_and(|stored| stored != value) {
                    return Err(Status::Stale);
                }
                self.reading_revisions.insert(key(revision), value.into());
            }
            binding.reading = Some(reading.clone());
            binding.language_plan = Some(plan.clone());
        }
        let stale = doc.plans.iter().flatten().filter(|plan| {
            let snap = &plan.snapshot;
            (snap.block_id == block.id || snap.transition.previous.as_ref().is_some_and(|p| p.block == block.id))
                && !doc.takes.iter().flatten().any(|t| t.plan_id == plan.id)
        }).map(|p| p.id.clone()).collect();
        self.remove_current_plans(&stale);
        if let Some(r) = old {
            self.release_readings([key(&r.original), key(&r.selected)].into_iter().collect());
        }
        Ok(())
    }
}
