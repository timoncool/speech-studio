//! The take check of PR #66 as one scenario table: the historical findings of that review, each a row over the written
//! text (written pauses, an ellipsis, pronunciation and stress marks), the kept edges, the sound the file carries, the
//! recorded inserted silence of a repaired take, the engine projection (cloud, Higgs, Drama, Supertonic), stale keys and
//! the two judges (the cheap sound flags and recognition). Every row asserts the block's status, the failure text, the
//! QC verdict, the take left active and the silence the check charges the take for, so a correct take is never turned
//! down and a faulty one is never let pass.

use super::*;
use crate::audio::flags::Norm;
use crate::audio::qc::Check;
use crate::speech::project::{Block, Chapter, QcSettings, Take};
use crate::speech::take_fix::Edit;
use crate::text::pron_dict::Entry;
use crate::voices::ref_pick::Word;

const SR: u32 = super::SR;

// ---------------------------------------------------------------------------------------------------------------
// The sound a row puts in its take's file.

/// Words with the envelope of speech: syllables wax and wane and a breath falls between the phrases, so the sound is not
/// the steady hum a model's defect check looks for.
fn speech(secs: f64) -> Vec<f32> {
    let n = (secs * SR as f64) as usize;
    let mut x: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / SR as f32;
            let syllable = (t * 2.0 * std::f32::consts::PI * 4.0).sin().abs();
            let amp = 0.004 + 0.3 * syllable;
            amp * (t * 2.0 * std::f32::consts::PI * 180.0).sin()
        })
        .collect();
    // a breath between the phrases: a few quiet frames, so the take's sound is no hum and its pauses are no gap
    let period = (0.5 * SR as f64) as usize;
    let breath = (0.08 * SR as f64) as usize;
    let mut at = period - breath / 2;
    while at + breath < n {
        x[at..at + breath].iter_mut().for_each(|v| *v = 0.0);
        at += period;
    }
    fade(x)
}

fn silence(secs: f64) -> Vec<f32> {
    vec![0.0; (secs * SR as f64) as usize]
}

/// A hard cut at an edge is a defect of the sound itself; the synthetic speech dies away like a recording does.
fn fade(mut x: Vec<f32>) -> Vec<f32> {
    let n = (SR as usize / 50).min(x.len() / 2);
    for k in 0..n {
        let f = k as f32 / n as f32;
        x[k] *= f;
        let at = x.len() - 1 - k;
        x[at] *= f;
    }
    x
}

fn clipped(secs: f64) -> Vec<f32> {
    let mut x = speech(secs);
    for at in (0..x.len().saturating_sub(3)).step_by(50) {
        x[at..at + 3].iter_mut().for_each(|v| *v = 1.0);
    }
    x
}

// ---------------------------------------------------------------------------------------------------------------
// A row and what the check must make of it.

#[derive(Default, Clone, Copy, PartialEq)]
enum ErrorKind {
    #[default]
    None,
    CheckFailed,
    Defects,
}

#[derive(Debug, Default, Clone, PartialEq)]
enum PlanKind {
    #[default]
    Any,
    Whole,
    NoEdits,
    Revoice(Vec<usize>),
    Cuts(usize),
}

#[derive(Default, Clone)]
struct Expect {
    status: &'static str,
    error: ErrorKind,
    ok: Option<bool>,
    issues: Vec<&'static str>,
    notes: Vec<&'static str>,
    active: Option<u32>,
    /// The written silence the check charges the take for: `inserted_s` and `inserted_inner_s`.
    inserted: Option<(f64, f64)>,
    /// The silence the kept part of the file carries (`kept_silence`).
    kept: Option<f64>,
    /// The engine's words the check compares against, when the projection itself is what the row tests.
    projection: Option<&'static str>,
}

#[derive(Default, Clone)]
struct RepairRow {
    /// The sentences the engine was given, one for each written sentence (a mismatch is a whole-block repair).
    alignment: Vec<&'static str>,
    check: Option<Check>,
    duration: f64,
    tail: f64,
    plan: PlanKind,
    /// Whether the per-sentence projections add up to the block's own projection.
    projection_adds: Option<bool>,
    /// The inserted silence the patch records: whole and between the phrases.
    record: Option<(f64, f64)>,
}

#[derive(Default, Clone)]
struct Row {
    name: &'static str,
    text: &'static str,
    language: &'static str,
    engine: &'static str,
    samples: Vec<f32>,
    cut: Option<[f64; 2]>,
    /// The inserted silence the take recorded when it was made or repaired: whole and between the phrases.
    record: Option<(f64, f64)>,
    /// The kinds of the cheap checks on; recognition runs when `heard` is set.
    want: Vec<&'static str>,
    strictness: &'static str,
    auto_stress: bool,
    dictionary: Vec<Entry>,
    heard: Option<Vec<(&'static str, f64, f64)>>,
    second_heard: Option<Vec<(&'static str, f64, f64)>>,
    /// The take was voiced from another text: its key is not the current one.
    stale: bool,
    flawed: Vec<&'static str>,
    pinned: bool,
    /// The pace the project learned from its other takes; `None` - no length judgement.
    pace: Option<f64>,
    repair: Option<RepairRow>,
    expect: Expect,
}

impl Row {
    fn new(name: &'static str, text: &'static str) -> Row {
        Row { name, text, language: "ru", engine: "higgs", strictness: "normal", want: vec!["defect"], ..Row::default() }
    }
    fn samples(mut self, samples: Vec<f32>) -> Row {
        self.samples = samples;
        self
    }
    fn cut(mut self, cut: Option<[f64; 2]>) -> Row {
        self.cut = cut;
        self
    }
    fn record(mut self, record: Option<(f64, f64)>) -> Row {
        self.record = record;
        self
    }
    fn language(mut self, language: &'static str) -> Row {
        self.language = language;
        self
    }
    fn engine(mut self, engine: &'static str) -> Row {
        self.engine = engine;
        self
    }
    fn strictness(mut self, strictness: &'static str) -> Row {
        self.strictness = strictness;
        self
    }
    fn pace(mut self, secs_per_syllable: f64) -> Row {
        self.pace = Some(secs_per_syllable);
        self
    }
    fn dictionary(mut self, dictionary: Vec<Entry>) -> Row {
        self.dictionary = dictionary;
        self
    }
    fn heard(mut self, words: &[(&'static str, f64, f64)]) -> Row {
        self.heard = Some(words.to_vec());
        self
    }
    fn stale(mut self) -> Row {
        self.stale = true;
        self
    }
    fn want(mut self, want: &[&'static str]) -> Row {
        self.want = want.to_vec();
        self
    }
    fn repair(mut self, repair: RepairRow) -> Row {
        self.repair = Some(repair);
        self
    }
    fn expect(mut self, expect: Expect) -> Row {
        self.expect = expect;
        self
    }
}

fn ok() -> Expect {
    Expect { ok: Some(true), status: "ready", ..Expect::default() }
}

fn failed(error: ErrorKind, issues: &[&'static str]) -> Expect {
    Expect { ok: Some(false), status: "failed", error, issues: issues.to_vec(), ..Expect::default() }
}

fn words(heard: &[(&'static str, f64, f64)]) -> Vec<(String, f64, f64)> {
    heard.iter().map(|(w, a, z)| ((*w).to_string(), *a, *z)).collect()
}

fn timed(heard: &[(&'static str, f64, f64)]) -> Vec<Word> {
    heard.iter().map(|(w, a, z)| Word { word: (*w).to_string(), start: *a, end: *z }).collect()
}

fn check(words: &[(&'static str, f64, f64)], passed: bool, issues: &[&str]) -> Check {
    Check {
        text_checked: true,
        passed,
        issues: issues.iter().map(|i| (*i).to_string()).collect(),
        timed: words.iter().map(|(w, a, z)| ((*w).to_string(), *a, *z)).collect(),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The check as `check_takes` runs it.

struct Judged {
    status: &'static str,
    error: Option<String>,
    qc: Option<Check>,
    active: Option<u32>,
    projection: String,
    inserted: (f64, f64),
    kept: Option<f64>,
    plan: Option<crate::speech::take_fix::Plan>,
    projection_adds: Option<bool>,
    record: Option<(f64, f64)>,
}

fn judged(row: &Row) -> Judged {
    let dir = tempfile::tempdir().expect("a workspace");
    let p = SpeechPaths {
        repo_root: dir.path().into(),
        workspace: dir.path().join("ws"),
        voices_dir: dir.path().join("voices"),
        models_root: dir.path().join("models"),
    };
    std::fs::create_dir_all(&p.workspace).unwrap();
    let pid = "0123456789";
    let mut block = Block { id: "b".into(), text: row.text.into(), pinned: row.pinned.then_some(1), ..Default::default() };
    block.takes.push(Take { n: 1, text: row.text.into(), ..Default::default() });
    let mut project = SpeechProject { name: "matrix".into(), ..Default::default() };
    project.settings.lang = row.language.into();
    project.settings.engine = row.engine.into();
    project.settings.auto_stress = row.auto_stress;
    project.settings.qc = QcSettings {
        asr_check: row.heard.is_some(),
        strictness: if row.strictness.is_empty() { "normal".into() } else { row.strictness.into() },
        takes: 1,
        similarity: false,
        heuristics: row.want.iter().map(|k| (*k).to_string()).collect(),
    };
    project.dictionary = row.dictionary.clone();
    project.chapters = vec![Chapter { id: "c".into(), title: String::new(), blocks: vec![block.clone()] }];
    let key = keys(&p, &project).remove("b").unwrap_or_default();
    let take_key = if row.stale { "a take voiced under the old projection".to_string() } else { key.clone() };
    let mut take = block.takes[0].clone();
    take.key = take_key;
    take.cut = row.cut;
    take.duration = (row.samples.len() as f64 / SR as f64).max(row.cut.map_or(0.0, |c| c[1]));
    take.inserted_silence = row.record.map(|(total, _)| total);
    take.inserted_silence_inner = row.record.map(|(_, inner)| inner);
    take.flawed = row.flawed.iter().map(|f| (*f).to_string()).collect();
    block.takes[0] = take.clone();
    block.active = Some(1);
    project.chapters[0].blocks[0] = block.clone();
    crate::speech::save(&p.workspace, pid, &project).expect("the matrix project saves");

    let lang = take_language(&project, &block);
    let projection = engine_text_of(&p, &project, &block, &block.text).expect("the projection prepares");
    if row.stale {
        let pauses = checked_pauses(&take, &take.text);
        return Judged {
            status: sp::status(&project, &block, &key),
            error: None,
            qc: None,
            active: block.active,
            projection,
            inserted: (pauses.inserted_s, pauses.inserted_inner_s),
            kept: None,
            plan: None,
            projection_adds: None,
            record: None,
        };
    }
    let want: Vec<String> = row.want.iter().map(|k| (*k).to_string()).collect();
    let asr_on = row.heard.is_some();
    let norm = Norm { secs_per_syllable: row.pace, ..Default::default() };
    let sound = measures_sound(&want, asr_on).then(|| sound_verdict(&take, &projection, &lang, asked_pace(&project, &block), &row.samples, &want, norm));
    let mut check = match &row.heard {
        Some(heard) => {
            let heard_text = heard.iter().map(|(w, _, _)| *w).collect::<Vec<_>>().join(" ");
            let (expected, heard_said) = crate::audio::qc::said_alike(&projection, &heard_text, &lang).expect("numbers are read alike");
            let mut c = crate::audio::qc::check(&expected, &heard_said, &project.settings.qc.strictness, &lang);
            c.heard = heard_text;
            let pauses = timing_pauses(&take, &block.text, &projection, &lang, &timed(heard));
            c.issues = crate::audio::qc::timing_issues(&timed(heard), used_sound_end(&take, sound.as_ref().map(|(f, _)| f)), &pauses);
            if crate::audio::qc::repeated(&crate::audio::qc::normalize_in(&expected, &lang), &crate::audio::qc::normalize_in(&heard_said, &lang)) {
                c.issues.push("repeat".into());
            }
            c.timed = words(heard);
            c
        }
        None => Check { passed: true, ..Default::default() },
    };
    if let Some((features, raised)) = &sound {
        check.speech_secs = Some(features.trimmed_s);
        check.syllables = Some(crate::audio::flags::syllables(&projection));
        check.lufs = features.lufs;
        let mut suspects = Vec::new();
        for flag in raised {
            match crate::audio::flags::role(flag) {
                crate::audio::flags::Role::Defect => check.issues.push(flag.clone()),
                crate::audio::flags::Role::Note => check.notes.push(flag.clone()),
                crate::audio::flags::Role::Suspect => suspects.push(flag.clone()),
            }
        }
        if !suspects.is_empty() {
            let written = engine_text_of(&p, &project, &block, &take.text).expect("the take's words prepare");
            let said_lang = crate::text::prep::block_lang(&block.text, &lang);
            let text_said = crate::audio::qc::said_alike(&written, "", &said_lang).expect("numbers are read alike").0;
            let heard_text = row.heard.as_ref().map(|h| h.iter().map(|(w, _, _)| *w).collect::<Vec<_>>().join(" ")).unwrap_or_default();
            let first = crate::audio::qc::said_alike(&written, &heard_text, &said_lang).expect("numbers are read alike").1;
            let second = row.second_heard.as_ref().map(|h| {
                let text = h.iter().map(|(w, _, _)| *w).collect::<Vec<_>>().join(" ");
                crate::audio::qc::said_alike(&written, &text, &said_lang).expect("numbers are read alike").1
            });
            let heard: Vec<&str> = std::iter::once(first.as_str()).chain(second.as_deref()).collect();
            match crate::audio::flags::verdict(&text_said, &heard) {
                Some("listen") => check.notes.push("listen".into()),
                Some(v) => check.issues.push(v.to_string()),
                None => check.notes.extend(suspects),
            }
        }
    }
    let qc = marked(Some(check), &take.flawed).unwrap_or_default();
    let checks = vec![(1u32, qc.clone())];
    let active = if row.pinned { Some(1) } else { best_checked(&checks).map(|(n, _)| *n) };
    let mut fresh = crate::speech::load(&p.workspace, pid).expect("the matrix project loads");
    fresh.chapters[0].blocks[0].takes[0].qc = Some(qc.clone());
    fresh.chapters[0].blocks[0].active = active;
    crate::speech::save(&p.workspace, pid, &fresh).expect("the matrix project saves");
    let failed_ids = if qc.ok() { Vec::new() } else { vec!["b".to_string()] };
    mark_checked(&p, pid, &["b".to_string()], &failed_ids).expect("the failure is written");
    let fresh = crate::speech::load(&p.workspace, pid).expect("the matrix project loads");
    let block = &fresh.chapters[0].blocks[0];
    let pauses = checked_pauses(&take, &take.text);
    let kept = sound.as_ref().map(|(f, _)| kept_silence(&take, pauses, f));
    let mut plan = None;
    let mut record = None;
    let mut projection_adds = None;
    if let Some(repair) = &row.repair {
        let alignment: Vec<String> = repair.alignment.iter().map(|s| (*s).to_string()).collect();
        let check = repair.check.clone().unwrap_or_default();
        let made = crate::speech::take_fix::plan_projected(&block.text, &alignment, &lang, &check, repair.duration, repair.tail);
        projection_adds = Some(sentence_projections_add_up(&alignment, &projection));
        let pauses = stx::written_pause(&block.text);
        let revived_pauses: BTreeMap<usize, (f64, f64)> = made
            .edits
            .iter()
            .filter_map(|edit| match edit {
                crate::speech::take_fix::Edit::Revoice { sentence, .. } => {
                    let inner = stx::written_pause(&made.sentences[*sentence]).inserted_inner_s;
                    let trailing = if *sentence + 1 == made.sentences.len() { pauses.trailing_s } else { 0.0 };
                    Some((*sentence, (inner + trailing, inner)))
                }
                crate::speech::take_fix::Edit::Cut { .. } => None,
            })
            .collect();
        record = Some(patch_record(&row.samples, SR, &take, &block.text, &made, &revived_pauses).expect("every planned revoice has pause metadata"));
        plan = Some(made);
    }
    Judged {
        status: sp::status(&fresh, block, &key),
        error: block.error.as_ref().map(|e| e.text.clone()),
        qc: Some(qc),
        active: block.active,
        projection,
        inserted: (pauses.inserted_s, pauses.inserted_inner_s),
        kept,
        plan,
        projection_adds,
        record,
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.11
}

fn contains_all(have: &[String], want: &[&'static str]) -> bool {
    want.iter().all(|w| have.iter().any(|h| h == w))
}

fn rows() -> Vec<Row> {
    let mut out = Vec::new();

    // -- trim × sound ---------------------------------------------------------------------------------------------
    out.push(
        Row::new("clean take passes", "Спокойной ночи, дорогие друзья.")
            .want(&["defect", "edge", "little_speech", "long_pause"])
            .samples(speech(3.0))
            .expect(ok()),
    );
    out.push(
        Row::new("written trailing pause is not a runaway", "Спокойной ночи. [pause 5s]")
            .samples([speech(1.4), silence(5.0)].concat())
            .record(Some((5.0, 0.0)))
            .expect(Expect { inserted: Some((5.0, 0.0)), kept: Some(5.0), ..ok() }),
    );
    out.push(
        Row::new("a trim that leaves part of the written pause carries it", "Спокойной ночи. [pause 5s]")
            .samples([speech(1.4), silence(4.9)].concat())
            .cut(Some([0.0, 6.3]))
            .record(Some((5.0, 0.0)))
            .expect(Expect { kept: Some(4.9), ..ok() }),
    );
    out.push(
        Row::new("a trim that took the written pause away is not charged for it", "Спокойной ночи. [pause 5s]")
            .samples(speech(1.4))
            .cut(Some([0.0, 1.4]))
            .record(Some((5.0, 0.0)))
            .expect(Expect { kept: Some(0.0), ..ok() }),
    );
    out.push(
        Row::new("a trim that took the leading written pause keeps no inner allowance", "[pause 3s] Спокойной ночи.")
            .samples(speech(1.4))
            .cut(Some([0.1, 1.5]))
            .record(Some((3.0, 0.0)))
            .expect(Expect { inserted: Some((3.0, 0.0)), kept: Some(0.0), ..ok() }),
    );
    out.push(
        Row::new("a trim of both edges keeps the written pause between the phrases", "Привет [pause 2s] мир.")
            .samples([speech(0.6), silence(2.0), speech(0.6)].concat())
            .cut(Some([0.1, 3.1]))
            .record(Some((2.0, 2.0)))
            .expect(Expect { kept: Some(2.0), ..ok() }),
    );
    out.push(
        Row::new("a short take is cut off", "Спокойной ночи, дорогие мои друзья.")
            .samples(speech(0.4))
            .expect(failed(ErrorKind::Defects, &["cutoff"])),
    );
    out.push(
        Row::new("a clipped take is a defect", "Спокойной ночи, дорогие друзья.")
            .want(&["clipping"])
            .samples(clipped(1.0))
            .expect(failed(ErrorKind::Defects, &["clipping"])),
    );

    out.push(
        Row::new("a too-short take is a suspect the words clear", "Привет мир.")
            .want(&["defect", "length"])
            .pace(0.9)
            .samples(speech(1.2))
            .heard(&[("привет", 0.0, 0.6), ("мир", 0.6, 1.2)])
            .expect(Expect { notes: vec!["too_short"], ..ok() }),
    );

    out.push(
        Row::new("a trimmed take is judged for little speech by the silence it keeps", "Спокойной ночи. [pause 5s]")
            .want(&["little_speech"])
            .samples([speech(0.6), silence(2.4), speech(0.3), silence(2.7)].concat())
            .cut(Some([0.2, 6.2]))
            .record(Some((5.0, 0.0)))
            .expect(Expect { inserted: Some((5.0, 0.0)), kept: Some(2.7), notes: vec!["little_speech"], ..ok() }),
    );

    // -- written pauses -------------------------------------------------------------------------------------------
    out.push(
        Row::new("an internal written pause is no long pause", "Привет [pause 2s] мир.")
            .want(&["defect", "long_pause"])
            .samples([speech(0.6), silence(2.0), speech(0.6)].concat())
            .record(Some((2.0, 2.0)))
            .expect(Expect { inserted: Some((2.0, 2.0)), kept: Some(2.0), ..ok() }),
    );
    out.push(
        Row::new("a written pause a repair removed cannot excuse an unrequested gap", "Привет [pause 5s] мир.")
            .want(&["defect", "long_pause"])
            .samples([speech(0.6), silence(4.0), speech(0.6)].concat())
            .record(Some((0.0, 0.0)))
            .heard(&[("привет", 0.0, 0.6), ("мир", 4.6, 5.2)])
            .expect(Expect {
                ok: Some(false),
                status: "failed",
                error: ErrorKind::Defects,
                issues: vec!["runaway", "gap"],
                notes: vec!["long_pause"],
                ..Expect::default()
            }),
    );
    out.push(
        Row::new("an edge written pause allows no inner gap", "Спокойной ночи. [pause 5s]")
            .want(&["defect", "long_pause"])
            .samples([speech(1.4), silence(5.0)].concat())
            .record(Some((5.0, 0.0)))
            .heard(&[("спокойной", 0.0, 0.7), ("ночи", 0.7, 1.4)])
            .expect(Expect { inserted: Some((5.0, 0.0)), kept: Some(5.0), ..ok() }),
    );

    // -- ellipsis -------------------------------------------------------------------------------------------------
    out.push(
        Row::new("an ellipsis lets the last word sound longer but writes no silence", "Ну...")
            .samples(speech(1.4))
            .record(Some((0.0, 0.0)))
            .heard(&[("ну", 0.0, 1.4)])
            .expect(Expect { inserted: Some((0.0, 0.0)), kept: Some(0.0), ..ok() }),
    );

    // -- pronunciation, stress, dictionary ------------------------------------------------------------------------
    out.push(
        Row::new("a dictionary word is the word that is said", "Alice slept.")
            .dictionary(vec![Entry { id: "e1".into(), find: "Alice".into(), say: "Maria".into(), ..Default::default() }])
            .samples(speech(1.3))
            .heard(&[("maria", 0.0, 0.6), ("slept", 0.6, 1.1)])
            .expect(Expect { projection: Some("Maria slept."), ..ok() }),
    );
    out.push(
        Row::new("a manual stress mark is not a letter recognition hears", "з+амок стоит.")
            .samples(speech(1.4))
            .heard(&[("замок", 0.0, 0.6), ("стоит", 0.6, 1.2)])
            .expect(Expect { projection: Some("замок стоит."), ..ok() }),
    );
    out.push(
        Row::new("an engine stress mark is dropped from the checked words", "c+at the cat")
            .language("auto")
            .engine(crate::engines::supertonic::ENGINE)
            .samples(speech(1.3))
            .heard(&[("cat", 0.0, 0.3), ("the", 0.3, 0.5), ("cat", 0.5, 0.8)])
            .expect(Expect { projection: Some("cat the cat"), ..ok() }),
    );

    // -- engine projection: cloud, Higgs, Drama -------------------------------------------------------------------
    out.push(
        Row::new("a cloud request and the verdict drop a direction note", "[speaking softly] Hello there.")
            .language("en")
            .engine("openrouter")
            .samples(speech(1.3))
            .heard(&[("hello", 0.0, 0.4), ("there", 0.4, 0.8)])
            .expect(Expect { projection: Some("Hello there."), ..ok() }),
    );
    out.push(
        Row::new("a cloud request drops a local engine's expression tag", "<|emotion:awe|>Hello there.")
            .language("en")
            .engine("openrouter")
            .samples(speech(1.3))
            .heard(&[("hello", 0.0, 0.4), ("there", 0.4, 0.8)])
            .expect(Expect { projection: Some("Hello there."), ..ok() }),
    );
    out.push(
        Row::new("a Higgs take keeps its tag in the request and the check reads no word of it", "<|emotion:awe|>Hello there.")
            .language("en")
            .engine("higgs")
            .samples(speech(1.3))
            .heard(&[("hello", 0.0, 0.4), ("there", 0.4, 0.8)])
            .expect(Expect { projection: Some("<|emotion:awe|>Hello there."), ..ok() }),
    );
    out.push(
        Row::new("a Drama take is checked against the engine's own words", "[laughs] Hello there.")
            .language("en")
            .engine(crate::engines::models::DRAMA_TTS)
            .samples(speech(1.3))
            .heard(&[("hello", 0.0, 0.4), ("there", 0.4, 0.8)])
            .expect(ok()),
    );

    // -- recognition judges the words -----------------------------------------------------------------------------
    out.push(
        Row::new("recognised words that match pass", "The quick brown fox.")
            .language("en")
            .want(&["defect"])
            .samples(speech(1.6))
            .heard(&[("the", 0.0, 0.3), ("quick", 0.3, 0.6), ("brown", 0.6, 1.0), ("fox", 1.0, 1.4)])
            .expect(Expect { projection: Some("The quick brown fox."), ..ok() }),
    );
    out.push(
        Row::new("other words heard fail the take", "The quick brown fox jumps.")
            .language("en")
            .strictness("strict")
            .samples(speech(1.8))
            .heard(&[("the", 0.0, 0.2), ("quick", 0.2, 0.4), ("brown", 0.4, 0.6), ("cat", 0.6, 0.9)])
            .expect(Expect { ok: Some(false), status: "failed", error: ErrorKind::CheckFailed, ..Expect::default() }),
    );
    out.push(
        Row::new("a loud tail after the last word is a tail", "Привет мир.")
            .samples([speech(1.2), speech(1.2)].concat())
            .heard(&[("привет", 0.0, 0.6), ("мир", 0.6, 1.2)])
            .expect(failed(ErrorKind::Defects, &["tail"])),
    );

    // -- stale keys -----------------------------------------------------------------------------------------------
    out.push(
        Row::new("a stale take keeps its verdict and is not judged", "Привет.")
            .samples(speech(1.0))
            .heard(&[("привет", 0.0, 0.6)])
            .stale()
            .expect(Expect { status: "stale", error: ErrorKind::None, active: Some(1), ..Expect::default() }),
    );

    // -- repair: plan and the inserted-silence record -------------------------------------------------------------
    out.push(
        Row::new("a voiced-again sentence does not count its pause twice", "Привет [pause 3s] мир. Потом ушли.")
            .samples([speech(0.4), silence(3.0), speech(0.4), silence(0.2), speech(1.6)].concat())
            .record(Some((3.0, 3.0)))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Привет [pause 3s] мир.", "Потом ушли."],
                check: Some(check(
                    &[("превет", 0.0, 0.4), ("мир", 4.0, 4.4), ("потом", 4.8, 5.2), ("ушли", 5.2, 5.6)],
                    false,
                    &[],
                )),
                duration: 5.6,
                tail: 0.0,
                plan: PlanKind::Revoice(vec![1]),
                projection_adds: None,
                record: Some((3.0, 3.0)),
            }),
    );
    out.push(
        Row::new("a cut at a written gap takes that pause from the record", "Привет [pause 3s] мир")
            .samples([speech(0.6), silence(6.8), speech(0.6)].concat())
            .record(Some((3.0, 3.0)))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Привет [pause 3s] мир"],
                check: Some(check(&[("привет", 0.0, 0.6), ("мир", 7.2, 7.8)], true, &["gap"])),
                duration: 8.0,
                tail: 0.0,
                plan: PlanKind::Cuts(1),
                projection_adds: None,
                record: Some((0.0, 0.0)),
            }),
    );
    out.push(
        Row::new("a cut at an unannotated gap keeps the written pause elsewhere", "Раз [pause 3s] два три.")
            .samples([speech(0.3), silence(4.0), speech(0.3), silence(4.9), speech(0.5)].concat())
            .record(Some((3.0, 3.0)))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Раз [pause 3s] два три."],
                check: Some(check(&[("раз", 0.0, 0.3), ("два", 4.3, 4.6), ("три", 9.3, 9.6)], true, &["gap"])),
                duration: 10.0,
                tail: 0.0,
                plan: PlanKind::Cuts(1),
                projection_adds: None,
                record: Some((3.0, 3.0)),
            }),
    );
    out.push(
        Row::new("a later gap cut keeps only the trailing part of the record", "Раз [pause 3s] два [pause 3s]")
            .samples([speech(0.3), silence(8.0), speech(0.3), silence(0.4)].concat())
            .record(Some((3.25, 3.0)))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Раз [pause 3s] два [pause 3s]"],
                check: Some(check(&[("раз", 0.0, 0.3), ("два", 8.3, 8.6)], true, &["gap"])),
                duration: 9.0,
                tail: 3.0,
                plan: PlanKind::Cuts(1),
                projection_adds: None,
                record: Some((0.25, 0.0)),
            }),
    );
    out.push(
        Row::new("a trimmed leading pause is not restored by a voiced sentence", "Hello small cat. [pause 3s] Good night my dear friend.")
            .samples([speech(0.9), silence(3.0), speech(2.1)].concat())
            .record(Some((0.0, 0.0)))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Hello small cat.", "[pause 3s] Good night my dear friend."],
                check: Some(check(
                    &[
                        ("hello", 0.0, 0.3), ("small", 0.3, 0.6), ("cat", 0.6, 0.9), ("good", 4.2, 4.5),
                        ("night", 4.5, 4.8), ("my", 4.8, 5.0), ("dear", 5.0, 5.3), ("fiend", 5.3, 5.7),
                    ],
                    false,
                    &[],
                )),
                duration: 6.0,
                tail: 0.0,
                plan: PlanKind::Revoice(vec![2]),
                projection_adds: None,
                record: Some((0.0, 0.0)),
            }),
    );
    out.push(
        Row::new("a voiced-again last sentence keeps the trailing written pause", "Hello small cat. Good night my dear friend [pause 5s]")
            .samples([speech(1.2), silence(5.0)].concat())
            .record(Some((5.0, 0.0)))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Hello small cat.", "Good night my dear friend [pause 5s]"],
                check: Some(check(
                    &[
                        ("hello", 0.0, 0.3), ("small", 0.3, 0.6), ("cat", 0.6, 0.9), ("good", 1.2, 1.5),
                        ("night", 1.5, 1.9), ("my", 1.9, 2.1), ("dear", 2.1, 2.4), ("fiend", 2.4, 2.7),
                    ],
                    false,
                    &[],
                )),
                duration: 6.2,
                tail: 5.0,
                plan: PlanKind::Revoice(vec![2]),
                projection_adds: None,
                record: Some((5.0, 0.0)),
            }),
    );
    out.push(
        Row::new("a sentence prepared alone with other words needs the whole block", "Hello there. Cat slept. Dog barked.")
            .samples(speech(3.0))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Hello there.", "Kitten slept.", "Dog barked."],
                check: Some(check(
                    &[("hello", 0.0, 0.3), ("there", 0.3, 0.6), ("kitten", 0.8, 1.2), ("slept", 1.2, 1.6), ("barked", 2.2, 2.6)],
                    false,
                    &[],
                )),
                duration: 3.0,
                tail: 0.0,
                plan: PlanKind::Revoice(vec![3]),
                projection_adds: Some(false),
                record: None,
            }),
    );
    out.push(
        Row::new("a cut-only plan survives a sentence-projection mismatch", "Hello there. Cat slept. Dog barked.")
            .samples(speech(4.0))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Hello there.", "Kitten slept.", "Dog barked."],
                check: Some(check(
                    &[("hello", 0.0, 0.3), ("there", 0.3, 0.6), ("cat", 0.8, 1.1), ("slept", 1.1, 1.5), ("dog", 1.8, 2.1), ("barked", 2.1, 2.5)],
                    true,
                    &["tail"],
                )),
                duration: 4.0,
                tail: 0.0,
                plan: PlanKind::Cuts(1),
                projection_adds: Some(false),
                record: None,
            }),
    );
    out.push(
        Row::new("a trimmed repaired take keeps its record when repaired again", "Спокойной ночи. [pause 5s]")
            .samples([speech(1.4), silence(4.9)].concat())
            .cut(Some([0.1, 6.3]))
            .record(Some((5.0, 0.0)))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Спокойной ночи.", "[pause 5s]"],
                check: Some(check(&[("спокойной", 0.0, 0.6), ("ночи", 0.6, 1.2)], true, &[])),
                duration: 6.3,
                tail: 5.0,
                plan: PlanKind::NoEdits,
                projection_adds: None,
                record: Some((5.0, 0.0)),
            }),
    );
    out.push(
        Row::new("a repair whose sentence mapping is wrong is voiced whole", "Hello there. Cat slept.")
            .samples(speech(2.0))
            .want(&[])
            .repair(RepairRow {
                alignment: vec!["Hello there."],
                check: Some(check(&[("hello", 0.0, 0.3), ("there", 0.3, 0.6)], true, &[])),
                duration: 1.5,
                tail: 0.0,
                plan: PlanKind::Whole,
                projection_adds: None,
                record: None,
            }),
    );
    out
}

// ---------------------------------------------------------------------------------------------------------------
// The rows, asserted.

#[test]
fn the_take_check_scenario_matrix() {
    let _lang = crate::i18n::test_language("en");
    let mut bad = Vec::new();
    for row in rows() {
        let j = judged(&row);
        let name = row.name;
        let e = &row.expect;
        if !e.status.is_empty() && j.status != e.status {
            bad.push(format!("{name}: status {:?}, wanted {:?}", j.status, e.status));
        }
        let want_error = match e.error {
            ErrorKind::None => String::new(),
            ErrorKind::CheckFailed => j.qc.as_ref().map(|q| t!("speech-qc-failed", heard = q.heard.clone())).unwrap_or_default(),
            ErrorKind::Defects => j.qc.as_ref().map(|q| t!("speech-qc-defects", list = crate::audio::qc::issue_names(&q.issues))).unwrap_or_default(),
        };
        match (&j.error, e.error) {
            (None, ErrorKind::None) => {}
            (Some(got), ErrorKind::None) => bad.push(format!("{name}: unexpected block error {got:?}")),
            (None, _) => bad.push(format!("{name}: no block error, wanted {want_error:?}")),
            (Some(got), _) if *got != want_error => bad.push(format!("{name}: block error {got:?}, wanted {want_error:?}")),
            _ => {}
        }
        if let Some(q) = &j.qc {
            if let Some(want) = e.ok {
                if q.ok() != want {
                    bad.push(format!("{name}: qc ok {}, wanted {want} (issues {:?}, notes {:?})", q.ok(), q.issues, q.notes));
                }
            }
            if !contains_all(&q.issues, &e.issues) {
                bad.push(format!("{name}: issues {:?}, wanted {:?}", q.issues, e.issues));
            }
            if !contains_all(&q.notes, &e.notes) {
                bad.push(format!("{name}: notes {:?}, wanted {:?}", q.notes, e.notes));
            }
            if row.heard.is_some() && !q.text_checked {
                bad.push(format!("{name}: the take was not text-checked"));
            }
            if !row.want.is_empty() && (q.speech_secs.is_none() || q.syllables.is_none()) {
                bad.push(format!("{name}: the sound was not measured into the verdict"));
            }
        }
        // the block keeps the best checked take active: a stale take is left as it was, the active one still marked
        let want_active = e.active.unwrap_or(1);
        if j.active != Some(want_active) {
            bad.push(format!("{name}: active {:?}, wanted {want_active:?}", j.active));
        }
        if let Some((total, inner)) = e.inserted {
            if !near(j.inserted.0, total) || !near(j.inserted.1, inner) {
                bad.push(format!("{name}: charged pauses {:?}, wanted ({total}, {inner})", j.inserted));
            }
        }
        if let Some(kept) = e.kept {
            match j.kept {
                Some(got) if near(got, kept) => {}
                other => bad.push(format!("{name}: kept silence {other:?}, wanted {kept}")),
            }
        }
        if let Some(projection) = e.projection {
            if j.projection != projection {
                bad.push(format!("{name}: projection {:?}, wanted {projection:?}", j.projection));
            }
        }
        if let Some(repair) = &row.repair {
            let plan = j.plan.as_ref().unwrap_or_else(|| panic!("{name}: no repair plan"));
            let kind = match &repair.plan {
                PlanKind::Any => None,
                PlanKind::Whole => Some(plan.whole),
                PlanKind::NoEdits => Some(!plan.whole && plan.edits.is_empty()),
                PlanKind::Cuts(n) => Some(!plan.whole && plan.edits.len() == *n && plan.edits.iter().all(|e| matches!(e, Edit::Cut { .. }))),
                PlanKind::Revoice(sentences) => Some(
                    !plan.whole
                        && plan.edits.iter().all(|e| matches!(e, Edit::Revoice { .. }))
                        && plan.edits.iter().filter_map(|e| if let Edit::Revoice { sentence, .. } = e { Some(sentence + 1) } else { None }).eq(sentences.iter().copied()),
                ),
            };
            if kind == Some(false) {
                bad.push(format!("{name}: plan {:?}, wanted {:?}", plan.edits, repair.plan));
            }
            if let Some((total, inner)) = repair.record {
                match j.record {
                    Some((got, got_inner)) if near(got, total) && near(got_inner, inner) => {}
                    other => bad.push(format!("{name}: recorded silence {other:?}, wanted ({total}, {inner})")),
                }
            }
            if let Some(adds) = repair.projection_adds {
                if j.projection_adds != Some(adds) {
                    bad.push(format!("{name}: sentence projections add up {:?}, wanted {adds}", j.projection_adds));
                }
            }
        }
    }
    assert!(bad.is_empty(), "the take-check matrix:\n{}", bad.join("\n"));
}
