use super::{capture::Access, AppState, HeaderMap};
use crate::performance::{compile, features, scenes, types::*};
use crate::speech::{acting::{language, raw_take::Reader, style}, api, jobs::acting, project::Block, SpeechPaths, SpeechProject};
use std::collections::{BTreeMap, BTreeSet};
use Status::{Inapplicable, Invalid, Stale};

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

fn scene_rows(
    paths: &SpeechPaths, book: &SpeechProject, bid: &str, revision: u64,
) -> Result<Vec<scenes::Row>, Status> {
    let doc = book.performance.as_ref().ok_or(Inapplicable)?;
    let chapter = book.chapters.iter().find(|c| c.blocks.iter().any(|b| b.id == bid)).ok_or(Stale)?;
    let scenes: Vec<_> = doc.scenes.iter().flatten().filter(|s| s.chapter == chapter.id).cloned().collect();
    if scenes.is_empty() { return Ok(Vec::new()); }
    let roles = doc.characters.as_deref().ok_or(Inapplicable)?;
    let mut blocks = Vec::new();
    let mut project_language = None;
    for (order, block) in chapter.blocks.iter().enumerate() {
        let role = roles.iter().find(|r| r.speaker == block.speaker).ok_or(Inapplicable)?;
        let binding = doc.bindings.iter().flatten().find(|b| b.block_id == block.id).ok_or(Inapplicable)?;
        let choice = selection(book, binding)?;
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
    Ok(scenes::preview(scenes::ChapterInput {
        id: &chapter.id, revision, roles, project_language: project_language.as_ref(), blocks: &blocks,
    }, &scenes)?.rows)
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
    let rows = scene_rows(&paths, book, bid, candidate.expected_revision)?;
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
