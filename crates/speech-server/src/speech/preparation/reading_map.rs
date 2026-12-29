use super::{jobs, opts, prep, pron_dict, stress, stress_engine, SpeechPaths, SpeechProject};
use crate::performance::types::{digest, scalar_slice, Focus, LanguagePlan, MapKind, MapStep, RangeMap, Reading, Status, TextMap};
use crate::speech::project::Block;

pub(crate) struct MappedReading {
    pub source: String,
    pub normalized: String,
    pub stressed: String,
    pub engine_text: String,
    pub map: RangeMap,
    pub parts: Vec<prep::Prepared>,
    reading: Reading,
    plan: LanguagePlan,
}

impl MappedReading {
    pub(crate) fn project(&self, reading: &Reading, plan: &LanguagePlan, focus: &Focus) -> Result<[u32; 2], Status> {
        if reading != &self.reading || plan != &self.plan {
            return Err(Status::Stale);
        }
        self.map.project(&self.source, &self.normalized, &self.stressed, &self.engine_text, focus)
    }
}

#[derive(Default)]
struct Layer {
    input: String,
    output: String,
    steps: Vec<MapStep>,
    src: u32,
    dst: u32,
}

impl Layer {
    fn append(&mut self, transition: &prep::projection::Transition, join_speech: bool) -> Result<(), String> {
        if join_speech && !self.output.is_empty() && !transition.output.is_empty() {
            let end = self.dst.checked_add(1).ok_or("engine text too long")?;
            self.steps.push(MapStep {
                src: [self.src; 2], dst: [self.dst, end], kind: MapKind::Insert,
                rule: "language".into(), group: None, owner: None,
            });
            self.output.push(' ');
            self.dst = end;
        }
        let shift = |base: u32, range: &std::ops::Range<usize>| -> Result<[u32; 2], String> {
            let at = |n| u32::try_from(n).ok().and_then(|v| base.checked_add(v)).ok_or("text too long");
            Ok([at(range.start)?, at(range.end)?])
        };
        for span in &transition.spans {
            let src = shift(self.src, &span.src)?;
            let dst = shift(self.dst, &span.dst)?;
            let kind = if span.src.is_empty() {
                MapKind::Insert
            } else if span.dst.is_empty() {
                MapKind::Delete
            } else if span.rule.as_ref() == "copy" {
                MapKind::Copy
            } else {
                MapKind::Replace
            };
            self.steps.push(MapStep {
                src, dst, kind, rule: span.rule.to_string(),
                group: (kind == MapKind::Replace).then(|| format!("{}:{}:{}", span.rule, src[0], src[1])),
                owner: span.owner.as_ref().map(|range| shift(self.src, range)).transpose()?,
            });
        }
        self.src = shift(self.src, &(0..transition.input.chars().count()))?[1];
        self.dst = shift(self.dst, &(0..transition.output.chars().count()))?[1];
        self.input.push_str(&transition.input);
        self.output.push_str(&transition.output);
        Ok(())
    }

    fn finish(self, expected: &str) -> Result<(String, TextMap), String> {
        if self.input != expected {
            return Err("disconnected reading layers".into());
        }
        let map = TextMap { src_hash: digest(expected), dst_hash: digest(&self.output), steps: self.steps };
        map.check(expected, &self.output).map_err(|e| format!("reading map: {e:?}"))?;
        Ok((self.output, map))
    }
}

pub(crate) fn prepare(
    paths: &SpeechPaths,
    project: &SpeechProject,
    block: &Block,
    source: &str,
    reading: &Reading,
    plan: &LanguagePlan,
    permitted: &impl Fn(u32) -> bool,
) -> Result<MappedReading, String> {
    let engine = project.engine_of(block);
    let voice = jobs::effective_voice(paths, project, block)?;
    let stress = project.settings.auto_stress && stress_engine::installed(&paths.repo_root);
    let options = opts(paths, project, project.lang_of(block), engine, voice.as_deref(), &project.dictionary, stress);
    let snapshot = pron_dict::compiled_with_global(&paths.repo_root, &project.dictionary)?;
    prepare_with(source, reading, plan, permitted, &options, &snapshot, |text| {
        stress_engine::shared(options.models_root)?.annotate(text)
    })
}

fn prepare_with(
    source: &str,
    reading: &Reading,
    plan: &LanguagePlan,
    permitted: &impl Fn(u32) -> bool,
    options: &super::Opts,
    compiled: &pron_dict::Compiled,
    mut annotate: impl FnMut(&str) -> Result<stress::Stressed, String>,
) -> Result<MappedReading, String> {
    plan.check(source, reading, permitted).map_err(|e| format!("language plan: {e:?}"))?;
    let end = u32::try_from(source.chars().count()).map_err(|_| "source too long")?;
    let mut boundaries = vec![0];
    for segment in &plan.segments {
        boundaries.extend([segment.from, segment.to]);
    }
    boundaries.push(end);
    boundaries.dedup();
    let mut sn = Layer::default();
    let mut nu = Layer::default();
    let mut ue = Layer::default();
    let mut parts = Vec::new();
    for pair in boundaries.windows(2) {
        let text = scalar_slice(source, [pair[0], pair[1]]).map_err(|e| format!("language range: {e:?}"))?;
        let mut core = options.core();
        core.lang = &plan.speech_at(pair[0]).effective;
        let trace = speech_engines::prepare::prepare_mapped(
            text, &core, compiled, crate::speech::text::adapter(core.engine), &mut annotate,
        )?;
        sn.append(&trace.sn, false)?;
        nu.append(&trace.nu, false)?;
        ue.append(&trace.ue, true)?;
        parts.push(trace.prepared);
    }
    let (normalized, sn) = sn.finish(source)?;
    let (stressed, nu) = nu.finish(&normalized)?;
    let (engine_text, ue) = ue.finish(&stressed)?;
    let binding = serde_json::to_string(&(
        reading, plan, compiled.content_key(), options.engine, options.voice, options.normalize,
        options.normalize_off, options.stress, &sn.dst_hash, &nu.dst_hash, &ue.dst_hash,
    )).map_err(|e| e.to_string())?;
    let map = RangeMap { version: digest(&binding), sn, nu, ue };
    Ok(MappedReading {
        source: source.into(), normalized, stressed, engine_text, map, parts,
        reading: reading.clone(), plan: plan.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::performance::types::{Language, LanguageSource, ReadingProfile, Segment, TextRevision};

    fn language(code: &str) -> Language {
        Language {
            selected: code.into(), effective: code.into(), source: LanguageSource::Block,
            engine_code: None, pronunciation: None,
        }
    }

    fn fixture(text: &str) -> (Reading, LanguagePlan) {
        let revision = TextRevision { id: "source".into(), rev: 1, digest: digest(text) };
        let reading = Reading {
            original: revision.clone(), selected: revision, requires_translation: false,
            approved: false, prepared_digest: digest(text),
        };
        let plan = LanguagePlan {
            source_lang: language("ru"), text_lang: language("ru"), speech_lang: language("ru"),
            voice_ref_lang: None, sample_lang: None, direction_lang: None, segments: Vec::new(),
            profile: ReadingProfile {
                id: "reader".into(), version: "1".into(), rules: Vec::new(), segmenter: "words".into(),
                alignment_unit: "word".into(), metric_unit: "word".into(), pronunciation: Vec::new(),
            },
        };
        (reading, plan)
    }

    fn project(mapped: &MappedReading, from: u32, expected: &str) -> Result<String, Status> {
        let focus = Focus { from, to: from + expected.chars().count() as u32, expected: expected.into() };
        let range = mapped.project(&mapped.reading, &mapped.plan, &focus)?;
        Ok(scalar_slice(&mapped.engine_text, range)?.into())
    }

    #[test]
    fn selected_revision_uses_both_dictionaries_and_rejects_partial_groups() {
        let root = tempfile::tempdir().unwrap();
        let paths = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("workspace"),
            models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
        };
        let source = "\u{1f600}кот  \r\nкот! 42";
        let (mut reading, mut plan) = fixture(source);
        reading.original = TextRevision { id: "original".into(), rev: 1, digest: digest("Автор") };
        reading.approved = true;
        let mut book = crate::speech::project::from_text("test", "Автор", "Narrator");
        book.settings.engine = "higgs".into();
        book.settings.auto_stress = false;
        book.settings.normalize = true;
        let rule = pron_dict::Entry { id: "same".into(), find: "кот".into(), say: "лев".into(), ..Default::default() };
        pron_dict::save_global(root.path(), std::slice::from_ref(&rule)).unwrap();
        book.dictionary.push(pron_dict::Entry {
            kind: "regex".into(), find: "кот(?=!)".into(), say: "тигр".into(), ..rule.clone()
        });
        let block = &book.chapters[0].blocks[0];
        let build = |text, reading: &Reading, plan: &LanguagePlan| prepare(&paths, &book, block, text, reading, plan, &|_| true);
        let mapped = build(source, &reading, &plan).unwrap();
        assert_eq!(block.text, "Автор");
        assert_eq!(mapped.engine_text, "\u{1f600}лев тигр! Сорок два");
        assert_eq!(project(&mapped, 1, "кот").unwrap(), "лев");
        assert_eq!(project(&mapped, 8, "кот").unwrap(), "тигр");
        assert_eq!(project(&mapped, 8, "ко"), Err(Status::Inapplicable));
        assert_eq!(project(&mapped, 13, "4"), Err(Status::Inapplicable));
        assert_eq!(project(&mapped, 13, "42").unwrap(), "Сорок два");
        assert_eq!(mapped.map.sn.check(&source.replace('\r', "\n"), &mapped.normalized), Err(Status::Stale));
        assert_eq!(mapped.map.nu.check(&mapped.normalized, "changed"), Err(Status::Stale));
        assert_eq!(mapped.map.ue.check(&mapped.stressed, "changed"), Err(Status::Stale));
        assert!(build("Автор", &reading, &plan).is_err());
        plan.profile.version = "2".into();
        let focus = Focus { from: 1, to: 4, expected: "кот".into() };
        assert_eq!(mapped.project(&reading, &plan, &focus), Err(Status::Stale));
        let changed = build(source, &reading, &plan).unwrap();
        assert_ne!(mapped.map.version, changed.map.version);
        reading.selected.rev += 1;
        assert_eq!(changed.project(&reading, &plan, &focus), Err(Status::Stale));
        assert_ne!(changed.map.version, build(source, &reading, &plan).unwrap().map.version);
        pron_dict::save_global(root.path(), &[pron_dict::Entry { say: "кит".into(), ..rule }]).unwrap();
        assert_eq!(project(&build(source, &reading, &plan).unwrap(), 1, "кот").unwrap(), "кит");
    }

    #[test]
    fn adjacent_languages_keep_scalar_owners_and_unowned_boundaries() {
        let source = "замок中文";
        let (reading, mut plan) = fixture(source);
        for (from, to, expected, code) in [(0, 5, "замок", "ru"), (5, 7, "中文", "zh")] {
            plan.segments.push(Segment {
                from, to, expected: expected.into(), text_lang: language(code), speech_lang: language(code),
                profile: plan.profile.clone(),
            });
        }
        let mut options = super::super::Opts {
            lang: "auto", voice: None, engine: "supertonic", entries: &[], normalize: true,
            normalize_off: &[], stress: true, models_root: std::path::Path::new("."),
        };
        let snapshot = pron_dict::compiled(&[]);
        let mut calls = 0;
        let mapped = prepare_with(source, &reading, &plan, &|_| true, &options, &snapshot, |word| {
            calls += 1;
            assert_eq!(word, "замок");
            Ok(stress::Stressed { text: "з+амок".into(), words: Vec::new() })
        }).unwrap();
        assert_eq!(calls, 1);
        assert_eq!(mapped.parts.len(), 2);
        assert_eq!(mapped.engine_text.as_bytes(), "за\u{301}мок 中文".as_bytes());
        assert_eq!(project(&mapped, 0, "замок").unwrap(), "за\u{301}мок");
        assert_eq!(project(&mapped, 5, "中文").unwrap(), "中文");
        assert_eq!(project(&mapped, 0, source), Err(Status::Inapplicable));
        assert!(prepare_with(source, &reading, &plan, &|at| at != 5, &options, &snapshot, |_| panic!()).is_err());
        options.stress = false;
        let plain = prepare_with(source, &reading, &plan, &|_| true, &options, &snapshot, |_| panic!()).unwrap();
        assert_eq!(plain.engine_text, "замок 中文");
        assert_ne!(mapped.map.version, plain.map.version);
    }

    #[test]
    fn drama_remark_and_pause_have_no_spoken_target() {
        let options = super::super::Opts {
            lang: "ru", voice: None, engine: "drama3", entries: &[], normalize: false,
            normalize_off: &[], stress: false, models_root: std::path::Path::new("."),
        };
        for source in ["(тихо)", "(тихо) тихо. [pause 50] тихо."] {
            let (reading, plan) = fixture(source);
            let mapped = prepare_with(source, &reading, &plan, &|_| true, &options, &pron_dict::compiled(&[]), |_| panic!()).unwrap();
            let original = super::super::prepare_with(source, &options, |_| panic!()).unwrap();
            assert_eq!(mapped.engine_text.as_bytes(), original.engine_text.as_bytes());
            assert_eq!(mapped.parts, [original]);
            assert_eq!(project(&mapped, 1, "тихо"), Err(Status::Inapplicable));
            if !mapped.engine_text.is_empty() {
                assert_eq!(project(&mapped, 7, "тихо").unwrap(), "тихо");
                assert_eq!(project(&mapped, 13, "[pause 50]"), Err(Status::Inapplicable));
                assert_eq!(project(&mapped, 24, "тихо").unwrap(), "тихо");
            }
        }
    }
}
