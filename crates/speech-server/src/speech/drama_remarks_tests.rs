//! The whole path of a Drama 3 remark in brackets: what preparation takes off and the engine is given, the QC reference
//! the take is checked against, the continuation transcript read from the take, the key the change makes stale and the
//! repair plan built from the projection. The table rows are the boundaries of the same rule, not one test per review
//! finding: numeric parentheses, word and line boundaries, quotes, stress, timestamps and directions across a sentence.

use std::path::Path;

use super::preparation::{self, opts as prep_opts};
use super::project as sp;
use super::project::{Block, SpeechProject, Take};
use crate::audio::qc;
use crate::engines::models::DRAMA_TTS;
use crate::text::prep;

fn paths(root: &Path) -> super::jobs::SpeechPaths {
    super::jobs::SpeechPaths {
        repo_root: root.into(),
        workspace: root.join("ws"),
        voices_dir: root.join("voices"),
        models_root: root.join("models"),
    }
}

fn block(text: &str) -> Block {
    Block { id: sp::new_id(), speaker: "n".into(), text: text.into(), ..Default::default() }
}

fn project_of(engine: &str, lang: &str, text: &str) -> SpeechProject {
    let mut project = SpeechProject::default();
    project.settings.engine = engine.into();
    project.settings.lang = lang.into();
    project.settings.auto_stress = false;
    project.chapters = vec![sp::Chapter { id: sp::new_id(), title: String::new(), blocks: vec![block(text)] }];
    project
}

fn prepared(p: &super::jobs::SpeechPaths, project: &SpeechProject, b: &Block) -> prep::Prepared {
    let entries = super::jobs::dictionary(p, project);
    let lang = project.lang_of(b);
    let engine = project.engine_of(b);
    let voice = project.voice_of(b);
    preparation::prepare(&b.text, &prep_opts(p, project, lang, engine, voice.as_deref(), &entries, false)).expect("preparation")
}

/// What the local engine is given for the prepared text: the adapter projection of every spoken piece, as the renderer
/// asks for it. It must be the same text the preview and the check see, or the check would judge words never given.
fn engine_input(prepared: &prep::Prepared, lang: &str, engine: &str) -> String {
    super::text::pieces(&prepared.text)
        .into_iter()
        .filter_map(|piece| match piece {
            super::text::Piece::Say(say) => Some(super::text::for_engine(&say, lang, engine).0),
            _ => None,
        })
        .filter(|say| !say.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn removed_remarks(prepared: &prep::Prepared) -> Vec<String> {
    prepared.steps.iter().filter(|s| s.layer == "engine" && s.rule == "remark").map(|s| s.from.clone()).collect()
}

struct Row {
    name: &'static str,
    engine: &'static str,
    lang: &'static str,
    text: &'static str,
    prepared: &'static str,
    engine_text: &'static str,
    words: &'static [&'static str],
    remarks: &'static [&'static str],
}

const ROWS: &[Row] = &[
    Row {
        name: "ordinary prose with a sound-like word stays speech",
        engine: DRAMA_TTS,
        lang: "ru",
        text: "Это (громкий голос) важно.",
        prepared: "Это (громкий голос) важно.",
        engine_text: "Это (громкий голос) важно.",
        words: &["это", "громкий", "голос", "важно"],
        remarks: &[],
    },
    Row {
        name: "a remark at the start is not heard",
        engine: DRAMA_TTS,
        lang: "en",
        text: "(with a smirk) Hello there.",
        prepared: "(with a smirk) Hello there.",
        engine_text: "Hello there.",
        words: &["hello", "there"],
        remarks: &["(with a smirk)"],
    },
    Row {
        name: "a remark between two words leaves the separator",
        engine: DRAMA_TTS,
        lang: "en",
        text: "Hello (whispering)world.",
        prepared: "Hello (whispering)world.",
        engine_text: "Hello world.",
        words: &["hello", "world"],
        remarks: &["(whispering)"],
    },
    Row {
        name: "a remark before a comma leaves the comma",
        engine: DRAMA_TTS,
        lang: "ru",
        text: "Ну (с усмешкой), давай.",
        prepared: "Ну (с усмешкой), давай.",
        engine_text: "Ну, давай.",
        words: &["ну", "давай"],
        remarks: &["(с усмешкой)"],
    },
    Row {
        name: "a number in brackets stays speech through normalization",
        engine: DRAMA_TTS,
        lang: "ru",
        text: "В 2020 (2020) году.",
        prepared: "В две тысячи двадцать (две тысячи двадцать) году.",
        engine_text: "В две тысячи двадцать (две тысячи двадцать) году.",
        words: &["в", "две", "тысячи", "двадцать", "две", "тысячи", "двадцать", "году"],
        remarks: &[],
    },
    Row {
        name: "a number and a remark side by side",
        engine: DRAMA_TTS,
        lang: "ru",
        text: "(2020) (с усмешкой) Да.",
        prepared: "(две тысячи двадцать) (с усмешкой) Да.",
        engine_text: "(две тысячи двадцать) Да.",
        words: &["две", "тысячи", "двадцать", "да"],
        remarks: &["(с усмешкой)"],
    },
    Row {
        name: "a full-width remark is a direction too",
        engine: DRAMA_TTS,
        lang: "zh",
        text: "（小声）走。",
        prepared: "（小声）走。",
        engine_text: "走。",
        words: &["走"],
        remarks: &["（小声）"],
    },
    Row {
        name: "the line a remark stood before keeps its speaker label on a line start",
        engine: DRAMA_TTS,
        lang: "en",
        text: "Hello.\n(whispering) JOHN: Go.",
        prepared: "Hello.\n(whispering) JOHN: Go.",
        engine_text: "Hello. Go.",
        words: &["hello", "go"],
        remarks: &["(whispering)"],
    },
    Row {
        name: "typographic quotes are delimiters, an inner apostrophe is not",
        engine: DRAMA_TTS,
        lang: "en",
        text: "‘We’re ready,’ she said.",
        prepared: "‘We’re ready,’ she said.",
        engine_text: "'We're ready,' she said.",
        words: &["we're", "ready", "she", "said"],
        remarks: &[],
    },
    Row {
        name: "a stress the engine places is not a word separator",
        engine: crate::engines::supertonic::ENGINE,
        lang: "ru",
        text: "Это з+амок.",
        prepared: "Это з+амок.",
        engine_text: "Это за\u{301}мок.",
        words: &["это", "замок"],
        remarks: &[],
    },
    Row {
        name: "a timestamp in prose is speech",
        engine: DRAMA_TTS,
        lang: "en",
        text: "12:30 (with a smirk) Hello.",
        prepared: "12:30 (with a smirk) Hello.",
        engine_text: "12:30 Hello.",
        words: &["1230", "hello"],
        remarks: &["(with a smirk)"],
    },
    Row {
        name: "a direction between sentences is not heard",
        engine: DRAMA_TTS,
        lang: "en",
        text: "Hello. (with anger) Go.",
        prepared: "Hello. (with anger) Go.",
        engine_text: "Hello. Go.",
        words: &["hello", "go"],
        remarks: &["(with anger)"],
    },
    Row {
        name: "a direction across a sentence cut is not heard",
        engine: DRAMA_TTS,
        lang: "en",
        text: "Hello.(with anger. Very upset) Get out now. Good night.",
        prepared: "Hello.(with anger. Very upset) Get out now. Good night.",
        engine_text: "Hello. Get out now. Good night.",
        words: &["hello", "get", "out", "now", "good", "night"],
        remarks: &["(with anger. Very upset)"],
    },
    Row {
        name: "another engine keeps the remark as words",
        engine: "higgs",
        lang: "en",
        text: "He said (with a smirk) it was fine.",
        prepared: "He said (with a smirk) it was fine.",
        engine_text: "He said (with a smirk) it was fine.",
        words: &["he", "said", "with", "a", "smirk", "it", "was", "fine"],
        remarks: &[],
    },
];

/// Prepared text, engine input, QC reference, continuation transcript, key and status of every row: one rule seen from
/// every place it decides what is heard and what is checked.
#[test]
fn the_whole_path_of_a_drama_remark() {
    let work = tempfile::tempdir().unwrap();
    let p = paths(work.path());
    for row in ROWS {
        let project = project_of(row.engine, row.lang, row.text);
        let b = project.chapters[0].blocks[0].clone();
        let prepared = prepared(&p, &project, &b);
        assert_eq!(prepared.text, row.prepared, "{}: prepared text", row.name);
        assert_eq!(prepared.engine_text, row.engine_text, "{}: preview projection", row.name);
        assert_eq!(engine_input(&prepared, row.lang, row.engine), row.engine_text, "{}: what the engine is given", row.name);
        assert_eq!(super::jobs::expected_spoken(&prepared), row.engine_text, "{}: QC reference", row.name);
        let words: Vec<String> = qc::normalize(&row.engine_text);
        assert_eq!(words, row.words, "{}: QC words", row.name);
        let check = qc::check(&row.engine_text, &row.words.join(" "), "normal", row.lang);
        assert!(check.passed && check.wer == 0.0, "{}: a correct take passes the check: {:?}", row.name, check.off);
        assert_eq!(removed_remarks(&prepared), row.remarks, "{}: the preview names what it took off", row.name);

        // the change makes a take of the old text rules stale, and an engine whose adapter did not change keeps its key
        let current = super::jobs::keys(&p, &project).remove(&b.id).expect("a key for the block");
        let tag = super::voice_tag(&p.voices_dir, project.voice_of(&b).as_deref());
        let old = sp::synth_key(&project, &b, &tag, &super::jobs::engine_tag(&p, &project, row.engine), super::jobs::ref_limit(&p.models_root), "");
        let mut voiced = b.clone();
        voiced.takes.push(Take { n: 1, key: old.clone(), duration: 1.0, spoken: row.engine_text.into(), ..Default::default() });
        voiced.active = Some(1);
        if row.engine == DRAMA_TTS {
            assert_ne!(old, current, "{}: the adapter revision reaches the key", row.name);
            assert_eq!(sp::status(&project, &voiced, &current), "stale", "{}: a take voiced before the rule needs a new render", row.name);
        } else {
            assert_eq!(old, current, "{}: an unchanged adapter keeps the key", row.name);
            assert_eq!(sp::status(&project, &voiced, &current), "ready", "{}: an unchanged adapter keeps the take", row.name);
        }
        let mut fresh = b.clone();
        fresh.takes.push(Take { n: 1, key: current.clone(), duration: 1.0, spoken: row.engine_text.into(), ..Default::default() });
        fresh.active = Some(1);
        assert_eq!(sp::status(&project, &fresh, &current), "ready", "{}: a take of the current rules is ready", row.name);
    }
}

/// A continuation reads the words recorded on the take when it was voiced: a Drama remark is not in them, while a legacy
/// take that recorded none cannot continue the block under today's rules.
#[test]
fn a_continuation_reads_the_recorded_words_of_the_take() {
    for row in ROWS {
        let mut project = project_of(row.engine, row.lang, row.text);
        project.settings.continuation = true;
        let source = project.chapters[0].blocks[0].clone();
        let next = block("Next line.");
        project.chapters[0].blocks.push(next.clone());

        let mut voiced = source.clone();
        voiced.takes.push(Take { n: 1, duration: 1.0, spoken: row.engine_text.into(), ..Default::default() });
        voiced.active = Some(1);
        project.chapters[0].blocks[0] = voiced;
        let (_, take) = sp::continuation_source(&project, &next).unwrap_or_else(|| panic!("{}: the recorded take continues", row.name));
        assert_eq!(take.spoken, row.engine_text, "{}: the continuation transcript is what the audio says", row.name);

        // a legacy take has no recorded words: today's preparation could put into the transcript words its audio never said
        let mut legacy = source.clone();
        legacy.takes.push(Take { n: 1, duration: 1.0, ..Default::default() });
        legacy.active = Some(1);
        project.chapters[0].blocks[0] = legacy;
        assert_eq!(sp::continuation_source(&project, &next), None, "{}: a legacy take does not continue", row.name);
    }
}

fn plan_of(source: &str, projection: &[String], check: &qc::Check, duration: f64, pause: f64) -> super::take_fix::Plan {
    super::take_fix::plan_projected(source, projection, "en", check, duration, pause)
}

/// The projection per written sentence, as `fix_take` builds it: the engine's view of one written sentence, which for a
/// Drama direction spanning sentence punctuation must stay one sentence (the whole direction is taken off).
fn projected_per_sentence(project: &SpeechProject, p: &super::jobs::SpeechPaths, text: &str) -> Vec<String> {
    let entries = super::jobs::dictionary(p, project);
    super::text::sentences(text)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|sentence| {
            let lang = project.settings.lang.as_str();
            let engine = project.settings.engine.as_str();
            let prepared = preparation::prepare(sentence, &prep_opts(p, project, lang, engine, None, &entries, false)).expect("preparation");
            super::jobs::expected_spoken(&prepared)
        })
        .collect()
}

fn span(edit: &super::take_fix::Edit) -> (f64, f64) {
    match edit {
        super::take_fix::Edit::Cut { from, to, .. } | super::take_fix::Edit::Revoice { from, to, .. } => (*from, *to),
    }
}

fn overlapping(plan: &super::take_fix::Plan) -> bool {
    let mut spans: Vec<(f64, f64)> = plan.edits.iter().map(span).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    spans.windows(2).any(|w| w[0].1 > w[1].0)
}

fn checked(timed: &[(&str, f64, f64)], passed: bool) -> qc::Check {
    qc::Check {
        text_checked: true,
        passed,
        timed: timed.iter().map(|(w, a, z)| (w.to_string(), *a, *z)).collect(),
        ..Default::default()
    }
}

/// A repair voices the written sentence the projection belongs to, not the fragment left by a cue: the direction spans a
/// sentence cut, and its whole sentence must be revoiced so the adapter takes the direction off again.
#[test]
fn a_repair_revoices_the_whole_sentence_a_direction_sits_in() {
    let work = tempfile::tempdir().unwrap();
    let p = paths(work.path());
    let source = "Hello.(with anger. Very upset) Get out now. Good night.";
    let project = project_of(DRAMA_TTS, "en", source);
    let projection = projected_per_sentence(&project, &p, source);
    assert_eq!(projection, ["Hello. Get out now.", "Good night."], "one written sentence, one projection");
    let whole = super::jobs::expected_spoken(&prepared(&p, &project, &project.chapters[0].blocks[0]));
    assert!(super::jobs::sentence_projections_add_up(&projection, &whole), "the sentences say the same words as the block: {projection:?} vs {whole}");
    let check = checked(
        &[("hello", 0.0, 0.3), ("get", 0.4, 0.6), ("out", 0.6, 0.8), ("wrong", 0.8, 1.0), ("good", 1.2, 1.4), ("night", 1.4, 1.6)],
        false,
    );
    let plan = plan_of(source, &projection, &check, 1.7, 0.0);
    assert!(!plan.whole, "{:?}", plan.edits);
    assert_eq!(plan.sentences.len(), 2, "the direction is not cut into a sentence of its own: {:?}", plan.sentences);
    match plan.edits.as_slice() {
        [super::take_fix::Edit::Revoice { sentence: 0, .. }] => {}
        other => panic!("the sentence with the direction is voiced again from its own text: {other:?}"),
    }
    assert!(plan.sentences[0].contains("(with anger. Very upset)"), "the revoiced source keeps the whole direction: {:?}", plan.sentences[0]);
    assert!(!overlapping(&plan), "{:?}", plan.edits);
}

/// A sentence the engine is given nothing for is cut, and the gap inside its hallucinated words is not cut again: the
/// splice applies original offsets, so a second cut inside the first would delete correctly spoken audio and empty it.
#[test]
fn a_cut_sentence_is_not_cut_again_by_its_gaps() {
    let work = tempfile::tempdir().unwrap();
    let p = paths(work.path());
    let source = "(with a smirk). Hello there. Good night.";
    let project = project_of(DRAMA_TTS, "en", source);
    let projection = projected_per_sentence(&project, &p, source);
    assert_eq!(projection, ["", "Hello there.", "Good night."]);
    let check = checked(
        &[("with", 0.0, 0.2), ("a", 0.2, 0.3), ("smirk", 2.4, 2.6), ("hello", 3.0, 3.3), ("there", 3.3, 3.6), ("good", 3.8, 4.1), ("night", 4.1, 4.4)],
        false,
    );
    let plan = plan_of(source, &projection, &check, 4.4, 0.0);
    assert_eq!(plan.edits.len(), 1, "the hallucinated introduction is one cut: {:?}", plan.edits);
    let (from, to) = span(&plan.edits[0]);
    assert_eq!((from, to), (0.0, 2.68), "{:?}", plan.edits);
    let tone: Vec<f32> = vec![0.1; (4.4 * super::jobs::SR as f64) as usize];
    let spliced = super::take_fix::splice(&tone, super::jobs::SR, &plan.edits, &Default::default());
    assert!(spliced.len() as f64 / super::jobs::SR as f64 > 1.0, "the correctly spoken rest survives: {:.2} s", spliced.len() as f64 / super::jobs::SR as f64);
}

/// A cut and the sentence voiced again beside it may not share audio: the splice applies both at the original offsets,
/// so the plan trims the cut to where the replacement starts.
#[test]
fn a_cut_beside_a_revoiced_sentence_does_not_overlap_it() {
    let work = tempfile::tempdir().unwrap();
    let p = paths(work.path());
    let source = "(with a smirk). Hello there.";
    let project = project_of(DRAMA_TTS, "en", source);
    let projection = projected_per_sentence(&project, &p, source);
    assert_eq!(projection, ["", "Hello there."]);
    let check = checked(&[("with", 0.0, 0.2), ("a", 0.2, 0.4), ("smirk", 0.4, 0.7), ("hello", 0.75, 1.0), ("their", 1.0, 1.3)], false);
    let plan = plan_of(source, &projection, &check, 1.4, 0.0);
    assert!(!plan.whole && !plan.edits.is_empty(), "{:?}", plan.edits);
    assert!(!overlapping(&plan), "edits must not share audio: {:?}", plan.edits);
    let cut = plan.edits.iter().find_map(|e| match e {
        super::take_fix::Edit::Cut { from, to, .. } => Some((*from, *to)),
        _ => None,
    });
    assert!(cut.is_some_and(|(from, to)| from == 0.0 && to <= 0.75), "the cut stops where the voiced sentence starts: {cut:?}");
}

/// A rule of the shared cleaner can read the block beyond one sentence: a speaker label after a mid-line colon is heard
/// in full, while a sentence prepared alone starts at a line start and drops it. The repair then declines a patch built
/// from per-sentence projections and voices the block again whole.
#[test]
fn a_repair_declines_a_projection_that_lost_the_block_context() {
    let work = tempfile::tempdir().unwrap();
    let p = paths(work.path());
    let source = "Nice blue day. WARNING: leave now. Bye.";
    let project = project_of("higgs", "en", source);
    let whole = super::jobs::expected_spoken(&prepared(&p, &project, &project.chapters[0].blocks[0]));
    assert_eq!(whole, source, "the block keeps the mid-line label: the engine hears it");
    let projection = projected_per_sentence(&project, &p, source);
    assert_eq!(projection, ["Nice blue day.", "leave now.", "Bye."], "a sentence alone starts at a line start");
    assert!(!super::jobs::sentence_projections_add_up(&projection, &whole), "the per-sentence words are not what the engine heard");
}

/// A block that is only a Drama direction is nothing to voice: it is skipped like a block of pauses, not failed as silent,
/// and the filters that wait for a take, ask for a voice or check the export follow the same projection.
#[test]
fn a_drama_block_of_directions_alone_is_skipped_not_failed() {
    let work = tempfile::tempdir().unwrap();
    let p = paths(work.path());
    let mut project = project_of(DRAMA_TTS, "ru", "(с усмешкой)");
    let direction = project.chapters[0].blocks[0].clone();
    let spoken = block("Привет.");
    project.chapters[0].blocks.push(spoken.clone());

    assert!(sp::says_nothing_in(&project, &direction));
    assert!(!sp::says_nothing_in(&project, &spoken));
    let keys = super::jobs::keys(&p, &project);
    let key = keys.get(&direction.id).cloned().unwrap_or_default();
    assert_eq!(sp::status(&project, &direction, &key), "skipped");
    let shown = sp::with_status(&project, &keys);
    assert_eq!(shown["status"][direction.id.as_str()]["state"], "skipped", "{shown}");
    // the engine needs a voice, but not for a block it would say nothing for
    assert_eq!(super::jobs::no_voice(&p, &project, &[direction.id.clone()]), None, "nothing to voice needs no voice");
    assert!(super::jobs::no_voice(&p, &project, &[spoken.id.clone()]).is_some(), "the spoken block still needs one");
    // the export skips it rather than failing the block as silent
    let check_states = super::jobs::export_check(&p, "pid", &project);
    let states: Vec<&str> = check_states.iter().filter_map(|x| x["block"].as_str()).collect();
    assert!(!states.contains(&direction.id.as_str()), "{states:?}");

    // the same text with an engine that reads the remark is speech and is voiced
    project.settings.engine = "higgs".into();
    assert!(!sp::says_nothing_in(&project, &direction));
    assert_eq!(sp::status(&project, &direction, "k"), "pending");
}
