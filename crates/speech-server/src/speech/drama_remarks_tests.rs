use std::collections::BTreeMap;

use super::project::{self, Block, Chapter, SpeechProject, Take};
use super::text::{check_adapter, projected_speech, Ignored};
use super::{prepare_text, PrepareText, SpeechPaths};
use crate::engines::{models::DRAMA_TTS, qwen_tts};
use crate::text::prep::Prepared;

fn preview(text: &str, lang: &str, engine: &str) -> Result<Prepared, String> {
    let root = tempfile::tempdir().unwrap();
    let paths = SpeechPaths {
        repo_root: root.path().to_path_buf(),
        workspace: root.path().join("workspace"),
        models_root: root.path().join("models"),
        voices_dir: root.path().join("voices"),
    };
    let request = PrepareText {
        text: text.into(),
        pid: None,
        block: None,
        lang: Some(lang.into()),
        engine: Some(engine.into()),
    };
    let preview = prepare_text(&paths, request)?;
    assert!(!preview.stress_applied);
    assert_eq!(preview.stress_missing, lang == "ru");
    assert!(!paths.workspace.exists() && !paths.models_root.exists());
    let opts = speech_engines::prepare::Opts {
        lang,
        engine,
        voice: None,
        entries: &[],
        normalize: true,
        normalize_off: &[],
        stress: false,
    };
    let prepared = speech_engines::prepare::prepare(text, &opts, |_| panic!("unexpected stress inference")).unwrap();
    assert_eq!(preview.prepared, prepared, "{engine}: {text}");
    Ok(prepared)
}

#[test]
fn preview_and_both_projections_agree_on_remarks_and_spoken_words() {
    for (engine, lang, source, expected, remarks) in [
        (DRAMA_TTS, "ru", "До (громкий голос) и после", "До (громкий голос) и после", vec![]),
        (DRAMA_TTS, "en", "(with a smirk) Hello", "Hello", vec!["(with a smirk)"]),
        ("higgs", "en", "(with a smirk) Hello", "(with a smirk) Hello", vec![]),
        (DRAMA_TTS, "ru", "(тихо)", "", vec!["(тихо)"]),
        (DRAMA_TTS, "zh", "（小声）", "", vec!["（小声）"]),
        (DRAMA_TTS, "ru", "[pause 50ms] (с усмешкой)", "", vec!["(с усмешкой)"]),
        (DRAMA_TTS, "ru", "(тихо) Слово", "Слово", vec!["(тихо)"]),
        (
            DRAMA_TTS, "ru", "Раз [pause 300ms] (тихо) [rate:1.2] два [pause 300ms] (с усмешкой) три",
            "Раз два три", vec!["(тихо)", "(с усмешкой)"],
        ),
    ] {
        let prepared = preview(source, lang, engine).unwrap();
        assert_eq!(prepared.text, source);
        assert_eq!(prepared.engine_text, expected, "{source}");
        assert_eq!(prepared.ignored, Ignored {
            remarks: remarks.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        });
        assert_eq!(prepared.steps.len(), remarks.len());
        for (step, remark) in prepared.steps.iter().zip(remarks) {
            assert_eq!((step.layer, step.rule.as_str(), step.from.as_str(), step.to.as_str()), ("engine", "remark", remark, ""));
        }
        for checking in [false, true] {
            assert_eq!(projected_speech(&prepared.text, lang, engine, checking), expected, "{source}");
        }
    }
    // Removing an unknown tag can expose a cue that was not a cue on the first pass.
    assert_eq!(projected_speech("(ти<|emotion:awe|>хо)", "ru", DRAMA_TTS, false), "(тихо)");
}

#[test]
fn a_normalized_parenthetical_number_remains_speech() {
    let prepared = preview("(2020)", "ru", DRAMA_TTS).unwrap();
    assert_eq!(prepared.text, "(две тысячи двадцать)");
    assert_eq!(prepared.engine_text, prepared.text);
    assert_eq!(prepared.ignored, Ignored::default());
    assert_eq!(prepared.steps.len(), 1);
    assert_eq!(prepared.steps[0].layer, "normalizer");
    assert_eq!(projected_speech(&prepared.text, "ru", DRAMA_TTS, false), prepared.engine_text);
    assert_eq!(check_adapter(DRAMA_TTS).apply(&prepared.text, "ru").0, prepared.engine_text);
}

#[test]
fn only_the_stress_qwen_speaks_an_acute_and_neither_checks_it() {
    for (engine, spoken, ignored) in [
        (qwen_tts::ENGINE, "Замок", true),
        (qwen_tts::ENGINE_STRESS, "За\u{301}мок", false),
    ] {
        let prepared = preview("З+амок", "ru", engine).unwrap();
        assert_eq!(prepared.text, "З+амок");
        assert_eq!(prepared.ignored.stress, ignored);
        assert_eq!(prepared.engine_text, spoken);
        assert_eq!(projected_speech(&prepared.text, "ru", engine, false), spoken);
        assert_eq!(check_adapter(engine).apply(&prepared.text, "ru").0, "Замок");
        assert_eq!(projected_speech(&prepared.text, "ru", engine, true), "Замок");
    }
}

#[test]
fn cloud_projection_is_plain_and_preview_rejects_unknown_engines() {
    let prepared = preview("<|emotion:awe|>Hello [laughs]", "en", "openrouter").unwrap();
    assert_eq!(prepared.engine_text, "<|emotion:awe|>Hello");
    for checking in [false, true] {
        assert_eq!(projected_speech(&prepared.text, "en", "openrouter", checking), "Hello");
    }
    let error = preview("Hello", "en", "missing-engine").unwrap_err();
    assert!(error.contains("missing-engine"), "{error}");
}

#[test]
fn snapshot_skips_only_silent_or_hidden_blocks_and_omits_their_fit() {
    let mut project = SpeechProject::default();
    project.settings.engine = DRAMA_TTS.into();
    project.settings.timeline = true;
    for (source, silent) in [
        ("(тихо)", true),
        ("（小声）", true),
        ("[pause 50ms] (с усмешкой)", true),
        ("<whisper>(тихо)</whisper>...", true),
        ("[rate:1.2] [pause 300ms]", true),
        ("[laughs]", false),
        ("(с усмешкой) Слово", false),
        ("(громкий голос)", false),
        ("(один (тихо) два)", false),
        ("(2020)", false),
        ("(две тысячи двадцать)", false),
    ] {
        let block = Block {
            id: "b".into(), text: source.into(), start: Some(0.0), end: Some(2.0), ..Default::default()
        };
        project.chapters = vec![Chapter { blocks: vec![block], ..Default::default() }];
        for hidden in [false, true] {
            project.chapters[0].blocks[0].hidden = hidden;
            assert_eq!(project::silent_for(&project, &project.chapters[0].blocks[0]), silent, "{source}");
            let snapshot = project::with_status(&project, &BTreeMap::from([("b".into(), "k".into())]));
            let entry = &snapshot["status"]["b"];
            assert_eq!(entry["state"], if silent || hidden { "skipped" } else { "pending" }, "{source}");
            assert_eq!(entry.get("fit").is_some(), !silent && !hidden, "{source}");
            assert_eq!(entry["key"], "k");
            assert_eq!(snapshot["chapters"][0]["blocks"][0]["text"], source);
        }
    }
}

#[test]
fn only_the_effective_drama_engine_skips_a_remark() {
    let mut project = SpeechProject::default();
    let mut block = Block { speaker: "Anna".into(), text: "(тихо)".into(), ..Default::default() };
    assert_eq!(project::status(&block, "k"), "pending");
    assert_eq!(project::status_for(&project, &block, "k"), "pending");
    project.cast_engines.insert("Anna".into(), DRAMA_TTS.into());
    assert_eq!(project::status_for(&project, &block, "k"), "skipped");
    block.engine = Some("higgs".into());
    assert_eq!(project::status_for(&project, &block, "k"), "pending");
    block.engine = Some(DRAMA_TTS.into());
    assert_eq!(project::status_for(&project, &block, "k"), "skipped");
    project.settings.one_voice = true;
    assert_eq!(project::status_for(&project, &block, "k"), "pending");
    project.settings.engine = DRAMA_TTS.into();
    block.engine = Some("higgs".into());
    assert_eq!(project::status_for(&project, &block, "k"), "skipped");
}

#[test]
fn active_recordings_and_approvals_survive_but_do_not_override_scene_breaks_or_hidden() {
    let mut project = SpeechProject::default();
    project.settings.engine = DRAMA_TTS.into();
    let mut block = Block {
        text: "(тихо)".into(),
        active: Some(1),
        takes: vec![Take { n: 1, key: "k".into(), source: "own".into(), ..Default::default() }],
        ..Default::default()
    };
    assert_eq!(project::status_for(&project, &block, "k"), "ready");
    assert_eq!(project::status_for(&project, &block, "other"), "stale");
    block.takes[0].source = "synth".into();
    assert_eq!(project::status_for(&project, &block, "k"), "skipped");
    block.review = "approved".into();
    assert_eq!(project::status_for(&project, &block, "other"), "ready");
    block.hidden = true;
    assert_eq!(project::status_for(&project, &block, "k"), "skipped");
    block.hidden = false;
    block.active = None;
    assert_eq!(project::status_for(&project, &block, "k"), "skipped");
    block.active = Some(1);
    block.text = "* * *".into();
    assert_eq!(project::status_for(&project, &block, "k"), "skipped");
}
