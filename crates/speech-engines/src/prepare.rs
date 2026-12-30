//! Ядро подготовки текста к движку: словарь, нормализация, ударения и адаптер разметки синтеза. Speech Studio
//! вызывает это же ядро для `POST /text/prepare`, и компаньон готовит текст той же функцией — результат
//! одинаков по построению.

use crate::catalog;

pub fn adapter(engine: &str) -> speech_text::adapter::Adapter {
    match engine {
        catalog::DRAMA_TTS => speech_text::adapter::Adapter::Drama,
        crate::supertonic::ENGINE => speech_text::adapter::Adapter::Plain {
            acute: true,
            own: speech_text::adapter::SUPERTONIC_TAGS[0].1,
        },
        // Mat's server wire adapter serializes these marks as + before the vowel.
        // Preserve them in preparation, including dictionary and manual overrides.
        catalog::MAT3 | crate::qwen::ENGINE_STRESS => speech_text::adapter::Adapter::Plain { acute: true, own: &[] },
        crate::qwen::ENGINE => speech_text::adapter::Adapter::Plain { acute: false, own: &[] },
        crate::audio8::ENGINE | crate::voxcpm::ENGINE => speech_text::adapter::Adapter::Plain { acute: false, own: &[] },
        _ => speech_text::adapter::Adapter::Higgs,
    }
}

pub struct Opts<'a> {
    pub lang: &'a str,
    pub voice: Option<&'a str>,
    pub engine: &'a str,
    pub entries: &'a [speech_text::pron_dict::Entry],
    pub normalize: bool,
    pub normalize_off: &'a [String],
    pub stress: bool,
}

impl<'a> Opts<'a> {
    pub fn rules(&self) -> speech_text::prep::Opts<'a> {
        speech_text::prep::Opts {
            lang: self.lang,
            voice: self.voice,
            engine: self.engine,
            entries: self.entries,
            normalize: self.normalize,
            normalize_off: self.normalize_off,
        }
    }
}

/// Текст через словарь, нормализацию, ударения (`annotate`) и адаптер движка. `ignored.stress` говорит, дошли ли
/// метки ударения до движка: ручные метки учитываются только движками, которые их читают (`reads.stress`).
pub fn prepare(
    text: &str,
    o: &Opts,
    annotate: impl FnOnce(&str) -> Result<speech_text::stress::Stressed, String>,
) -> Result<speech_text::prep::Prepared, String> {
    let draft = speech_text::prep::prepare(text, &o.rules()).annotate_if_russian(o.stress, annotate)?;
    let manual_stress = draft.manual_stress;
    let mut prepared = draft.finish(adapter(o.engine));
    prepared.ignored.stress = ignored_stress(o.engine, manual_stress);
    Ok(prepared)
}

fn ignored_stress(engine: &str, manual: bool) -> bool {
    manual && !catalog::get(engine).is_some_and(|e| e.reads.stress)
}

pub fn prepare_mapped(
    text: &str,
    o: &Opts,
    compiled: &speech_text::pron_dict::Compiled,
    format: speech_text::adapter::Adapter,
    annotate: impl FnOnce(&str) -> Result<speech_text::stress::Stressed, String>,
) -> Result<speech_text::prep::projection::Trace, String> {
    let mut trace = speech_text::prep::projection::prepare(text, &o.rules(), compiled, format, o.stress, annotate)?;
    trace.prepared.ignored.stress = ignored_stress(o.engine, trace.manual_stress);
    Ok(trace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use speech_text::adapter::Adapter;

    /// Имитация рантайма: `Stressed.text` держит ручную метку «+» перед гласной (как `Rules::render`), а адаптер
    /// движка превращает её в свой знак (или снимает её).
    fn stressed(text: &str) -> Result<speech_text::stress::Stressed, String> {
        Ok(speech_text::stress::Stressed { text: text.into(), words: Vec::new() })
    }

    fn opts<'a>(lang: &'a str, engine: &'a str, stress: bool) -> Opts<'a> {
        Opts {
            lang,
            voice: None,
            engine,
            entries: &[],
            normalize: false,
            normalize_off: &[],
            stress,
        }
    }

    #[test]
    fn ru2a_fixed_readings_at_every_engine_input() {
        let entries = [speech_text::pron_dict::Entry {
            id: "lock".into(),
            find: "замок".into(),
            say: "замо́к".into(),
            lang: "ru".into(),
            ..Default::default()
        }];
        let compiled = speech_text::pron_dict::compiled(&entries);
        let input = "з+амок замо́к замок но́чи все всё";
        let marked = "з+амок зам+ок зам+ок н+очи все всё";
        for engine in catalog::all() {
            let id = engine.id;
            let options = Opts { entries: &entries, normalize: true, ..opts("ru", id, true) };
            let expected = match id {
                "supertonic" | "qwen3-tts-ru" | catalog::MAT3 => "за́мок замо́к замо́к но́чи все всё",
                _ => "замок замок замок ночи все всё",
            };
            let prepared = prepare(input, &options, stressed).unwrap();
            assert_eq!(prepared.text, marked, "{id}");
            assert_eq!(prepared.engine_text, expected, "{id}");
            let trace = prepare_mapped(input, &options, &compiled, adapter(id), stressed).unwrap();
            assert_eq!(trace.ue.output, expected, "{id}");
        }
    }

    #[test]
    fn ru2a_dictionary_and_manual_marks_reach_each_adapter_before_automatic_stress() {
        let entries = [speech_text::pron_dict::Entry {
            id: "user".into(),
            find: "замок".into(),
            say: "замо́к".into(),
            lang: "ru".into(),
            ..Default::default()
        }];
        let compiled = speech_text::pron_dict::compiled(&entries);
        for engine in catalog::all() {
            let id = engine.id;
            let options = Opts { entries: &entries, ..opts("ru", id, true) };
            let input = "за́мок замок ёлка елка";
            let trace = prepare_mapped(input, &options, &compiled, adapter(id), |marked| {
                assert_eq!(marked, "з+амок зам+ок ёлка елка", "{id}");
                stressed("з+амок зам+ок ёлка ёлка")
            }).unwrap();
            let expected = if engine.reads.stress {
                "за́мок замо́к ёлка ёлка"
            } else {
                "замок замок ёлка ёлка"
            };
            assert!(engine.reads.yo, "{id}");
            assert_eq!(trace.ue.output, expected, "{id}");
            assert_eq!(trace.prepared.ignored.stress, !engine.reads.stress, "{id}");
            let foreign = prepare(input, &opts("uk", id, true), |_| panic!("unexpected RUAccent")).unwrap();
            assert_eq!(foreign.engine_text, input, "{id}");
            assert!(!foreign.ignored.stress, "{id}");
        }
    }

    #[test]
    fn ru2a_catalog_routes_automatic_and_manual_stress() {
        let compiled = speech_text::pron_dict::compiled(&[]);
        for engine in catalog::all() {
            let id = engine.id;
            let reads = match id {
                "supertonic" | "qwen3-tts-ru" | catalog::MAT3 => true,
                "higgs" | "drama3" | "qwen3-tts" | "audio8" | "voxcpm2"
                | "openrouter" | "google" | "fal" | "runware" => false,
                _ => panic!("Missing RUAccent audit for {id}"),
            };
            assert_eq!(engine.reads.stress, reads, "{id}");
            let expected = if reads { "ёлка и за\u{301}мок" } else { "ёлка и замок" };
            let automatic = prepare_mapped(
                "елка и замок",
                &opts("ru", id, true),
                &compiled,
                adapter(id),
                |input| {
                    assert_eq!(input, "елка и замок");
                    stressed("ёлка и з+амок")
                },
            )
            .unwrap();
            assert_eq!(automatic.prepared.text, "ёлка и з+амок", "{id}");
            assert_eq!(automatic.ue.output, expected, "{id}");
            assert!(!automatic.prepared.ignored.stress, "{id}");

            let manual = prepare("ёлка и з+амок", &opts("ru", id, false), stressed).unwrap();
            assert_eq!(manual.engine_text, expected, "{id}");
            assert_eq!(manual.ignored.stress, !reads, "{id}");
        }
    }

    #[test]
    fn the_stress_adapter_engine_reads_marks_the_rest_drops_them() {
        let p = prepare("Он зашёл в з+амок.", &opts("ru", crate::qwen::ENGINE_STRESS, true), stressed).unwrap();
        assert!(!p.ignored.stress, "{:?}", p.ignored);
        assert!(p.engine_text.contains("за\u{301}мок"), "{}", p.engine_text);
        let p = prepare("Он зашёл в з+амок.", &opts("ru", crate::qwen::ENGINE, true), stressed).unwrap();
        assert!(p.ignored.stress, "{:?}", p.ignored);
        assert!(p.engine_text.contains("замок") && !p.engine_text.contains('+'), "{}", p.engine_text);
    }

    #[test]
    fn without_stress_the_annotator_is_never_called() {
        let p = prepare(
            "Он зашёл в з+амок.",
            &opts("ru", crate::qwen::ENGINE_STRESS, false),
            |_| panic!("annotate must not run with stress: false"),
        )
        .unwrap();
        assert!(p.engine_text.contains("за\u{301}мок"), "{}", p.engine_text);
    }

    #[test]
    fn voxcpm_uses_plain_text_without_stress() {
        assert!(matches!(adapter("voxcpm2"), Adapter::Plain { acute: false, own: [] }));
        let p = prepare("Он зашёл в з+амок.", &opts("ru", "voxcpm2", true), stressed).unwrap();
        assert!(p.ignored.stress);
        assert_eq!(p.engine_text, "Он зашёл в замок.");
    }

    #[test]
    fn each_engine_gets_its_own_adapter() {
        assert!(matches!(adapter("supertonic"), Adapter::Plain { acute: true, .. }));
        assert!(matches!(adapter("drama3"), Adapter::Drama));
        assert!(matches!(adapter("unknown"), Adapter::Higgs));
        assert!(matches!(adapter(crate::audio8::ENGINE), Adapter::Plain { acute: false, .. }));
    }
}
