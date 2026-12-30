use super::slots::{self, Handler, Registration, Route, Unit};
use acpp_server::Mode;
use serde_json::{json, Value};

const MODEL: &str = "fish_realtime_q8_0";
const FAMILY: &str = "fish_realtime";
const RATE: u32 = 16_000;
const MAX_FRAMES: usize = RATE as usize * 120;

struct Question;

impl slots::Session<slots::Asr> for Question {
    fn process(&mut self, input: slots::Recognition, cancelled: slots::Cancel<'_>)
        -> slots::Check<slots::Transcript>
    {
        if cancelled() { return Err("cancelled"); }
        if input.language != "auto" { return Err("unsupported_language"); }
        if input.prompt.is_some() { return Err("unknown_request_parameter"); }
        let reader = hound::WavReader::open(input.wav).map_err(|_| "invalid_audio")?;
        if reader.spec().channels != 1 || reader.spec().sample_rate != RATE || reader.duration() == 0 {
            return Err("invalid_audio");
        }
        if reader.duration() as usize > MAX_FRAMES { return Err("select_shorter_audio"); }
        if cancelled() { return Err("cancelled"); }
        Err("missing_contract")
    }
}

#[derive(Default)]
struct LiveQuestion {
    frames: usize,
    closed: bool,
}

impl slots::Session<slots::Live> for LiveQuestion {
    fn process(&mut self, input: slots::LiveFrame, cancelled: slots::Cancel<'_>)
        -> slots::Check<slots::LiveResult>
    {
        use slots::{LiveFrame, LiveResult};
        // Live tears down a cancelled session with Reset and a set stop flag.
        if matches!(input, LiveFrame::Reset) {
            *self = Self::default();
            return Ok(LiveResult::Done);
        }
        if cancelled() {
            self.closed = true;
            return Err("cancelled");
        }
        match input {
            _ if self.closed => Err("selection_changed"),
            LiveFrame::Recognize { pcm16k, lang } => {
                if lang != "auto" { return Err("unsupported_language"); }
                if pcm16k.len() > MAX_FRAMES - self.frames {
                    self.closed = true;
                    return Err("select_shorter_audio");
                }
                if pcm16k.is_empty() || !pcm16k.iter().all(|sample| sample.is_finite()) {
                    return Err("invalid_audio");
                }
                self.frames += pcm16k.len();
                Err("missing_contract")
            }
            LiveFrame::Flush => {
                self.closed = true;
                Err("missing_contract")
            }
            _ => Err("unsupported_stage"),
        }
    }
}

pub(super) fn matches(row: &Value) -> bool {
    row["engine"] == "audio.cpp" && row["family"] == FAMILY && row["model"] == MODEL
        && row["task"] == "asr" && matches!(row["mode"].as_str(), Some("offline" | "streaming"))
}

pub(super) fn rules(has: impl Fn(&str, &str) -> bool) -> Value {
    let mut request = json!({
        "system_prompt":{"type":"string"},
        "instruct":{"type":"string"},
        "enable_thinking":{"type":"boolean"},
        "max_tokens":{"type":"integer","minimum":1,"maximum":2048},
        "temperature":{"type":"number","minimum":0,"maximum":2},
        "top_p":{"type":"number","minimum":0,"maximum":1},
        "top_k":{"type":"integer","minimum":0},
        "seed":{"type":"integer","minimum":0,"maximum":u32::MAX}
    });
    request.as_object_mut().unwrap().retain(|key, _| has("request_params", key));
    json!({"session":{}, "request":request})
}

pub(super) fn register() -> Vec<Registration> {
    // A GGUF identity is not a release receipt. Neither transcript segments nor
    // LiveResult::Text distinguish final answers from reasoning and tool calls.
    let registration = |mode, handler| Registration {
        route: Route { engine: "audio.cpp", family: FAMILY, model: MODEL, task: "asr", mode },
        unit: Unit::Model {
            id: MODEL, variant: "q8_0",
            files: &[("weights", "Fish-Realtime1-Mini-Thinker-GGUF/Fish-Realtime1-Mini-Thinker-Q8_0.gguf")],
        },
        protocol: FAMILY,
        abi: "gguf",
        verify: |_| Err("missing_release"),
        handler,
    };
    vec![
        registration(Mode::Offline, Handler::Asr(|_, _| Ok(Box::new(Question)))),
        registration(Mode::Streaming, Handler::Live(|_, _| Ok(Box::new(LiveQuestion::default())))),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, LiveProfile, ProfileSelection};

    fn probe(mode: Mode) -> Value {
        json!({
            "engine":"audio.cpp","family":FAMILY,"model":MODEL,"task":"asr","mode":mode,
            "running":true,"usable":true,"installed":true,"available":true,
            "planned_backend":"cpu","backend":"cpu","release_id":"foreign","generation":"g1",
            "protocol":FAMILY,"abi":"gguf","variant":"q8_0","files":["weights"]
        })
    }

    fn choice(row: &Value, request: Value) -> ProfileSelection {
        serde_json::from_value(json!({"route_id":profiles::route_id(row),"request":request})).unwrap()
    }

    #[test]
    fn listening_preserves_literal_request_without_promoting_it_to_session() {
        let row = probe(Mode::Offline);
        let request = json!({
            "system_prompt":"auto", "instruct":r#"{"tool_calls":[{"name":"open"}]}"#,
            "enable_thinking":false,"max_tokens":2048,"temperature":0.6,"top_p":0.9,
            "top_k":0,"seed":4294967295_u64
        });
        let selected = choice(&row, request.clone());
        let checked = selected.checked(Some(MODEL)).unwrap();
        assert!(matches!(slots::listening(checked), Some(("fish_thinker", Unit::Model { id: MODEL, .. }))));
        assert_eq!(json!(selected)["request"], request);
        assert!(!format!("{selected:?}").contains("tool_calls"));
        assert!(selected.session.is_empty());
        assert!(choice(&row, json!({})).request.is_empty());
        assert_eq!(selected.checked(Some("fish_audio")).unwrap_err(), "route_changed");
        let mut wrong = selected;
        wrong.session = std::mem::take(&mut wrong.request);
        assert_eq!(wrong.checked(None).unwrap_err(), "unknown_session_parameter");
    }

    #[test]
    fn listening_reopens_only_file_settings_without_creating_lines() {
        use crate::listening::ListenProject;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("project.json");
        let mut saved = json!(ListenProject::new("test", "question.wav", "test"));
        let request = json!({"instruct":"<a>text</a>", "temperature":0, "enable_thinking":true});
        saved["settings"]["profiles"] = json!({"asr":choice(&probe(Mode::Offline), request.clone())});
        std::fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
        let reopened: ListenProject = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        reopened.validate().unwrap();
        assert!(reopened.lines.is_empty());
        assert_eq!(json!(reopened)["settings"]["profiles"]["asr"]["request"], request);
        saved["settings"]["profiles"]["asr"] = json!(choice(&probe(Mode::Streaming), request));
        let incompatible: ListenProject = serde_json::from_value(saved).unwrap();
        assert!(incompatible.validate().is_err());
    }

    #[test]
    fn rejects_out_of_range_and_executable_fields() {
        let row = probe(Mode::Offline);
        for request in [
            json!({"temperature":2.01}), json!({"top_p":-0.1}), json!({"seed":4294967296_u64}),
            json!({"max_tokens":0}), json!({"max_tokens":2049}), json!({"instruct":false}),
            json!({"tool_calls":true}), json!({"top_k":-1}), json!({"system_prompt":"a\0b"}),
            json!({"path":"model.gguf"}), json!({"session":true}),
        ] {
            let parsed = serde_json::from_value::<ProfileSelection>(json!({
                "route_id":profiles::route_id(&row),"request":request
            }));
            assert!(parsed.is_err() || parsed.unwrap().checked(None).is_err());
        }
    }

    #[test]
    fn file_gate_rejects_overlong_audio_without_truncating_or_dispatching() {
        let mut registrations = register();
        registrations[0].verify = |_| Ok(());
        let registry = slots::TestRegistry::new("fish_thinker", registrations).unwrap();
        let mut rows = [probe(Mode::Offline)];
        rows[0]["request_params"] = json!(["instruct", "top_p"]);
        profiles::describe(&mut rows);
        let selected = choice(&rows[0], json!({"instruct":"<script>open()</script>", "top_p":0.5}));
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("sample.wav");
        let run = |lang: &str, cancelled: bool| {
            let bound = registry.bind::<slots::Asr>(&rows, &selected).unwrap().unwrap();
            assert_eq!(bound.selection(), &selected);
            let input = slots::Recognition { wav: wav.clone(), language: lang.into(), prompt: None };
            bound.run(&rows, input, &|| cancelled).err()
        };
        assert_eq!(run("auto", true), Some("cancelled"));
        assert_eq!(run("ru", false), Some("unsupported_language"));
        assert_eq!(run("auto", false), Some("invalid_audio"));
        for (rate, channels, frames, reason) in [
            (8000, 1, 10, "invalid_audio"),
            (RATE, 2, 10, "invalid_audio"),
            (RATE, 1, MAX_FRAMES, "missing_contract"),
            (RATE, 1, MAX_FRAMES + 1, "select_shorter_audio"),
        ] {
            let mut writer = hound::WavWriter::create(&wav, hound::WavSpec {
                channels, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
            }).unwrap();
            for _ in 0..frames { writer.write_sample(0_i16).unwrap(); }
            writer.finalize().unwrap();
            assert_eq!(run("auto", false), Some(reason));
        }
        let bound = registry.bind::<slots::Asr>(&rows, &selected).unwrap().unwrap();
        let mut changed = rows.clone();
        changed[0]["generation"] = "g2".into();
        assert!(matches!(bound.open_checked(&changed, &|| false), Err("generation_changed")));
    }

    #[test]
    fn streaming_budget_and_cancellation_are_scoped_to_one_question() {
        use slots::{LiveFrame, LiveResult};
        let mut registrations = register();
        registrations[1].verify = |_| Ok(());
        let registry = slots::TestRegistry::new("fish_thinker", registrations).unwrap();
        let mut rows = [probe(Mode::Streaming)];
        profiles::describe(&mut rows);
        let selected = choice(&rows[0], json!({}));
        let bound = registry.bind::<slots::Live>(&rows, &selected).unwrap().unwrap();
        let mut session = bound.open_checked(&rows, &|| false).unwrap();
        let frame = |count| LiveFrame::Recognize { pcm16k: vec![0.; count], lang: "auto".into() };
        assert_eq!(session.process(frame(MAX_FRAMES), &|| false).err(), Some("missing_contract"));
        assert_eq!(session.process(frame(1), &|| false).err(), Some("select_shorter_audio"));
        assert_eq!(session.process(LiveFrame::Flush, &|| false).err(), Some("selection_changed"));
        assert!(matches!(session.process(LiveFrame::Reset, &|| true), Ok(LiveResult::Done)));
        assert_eq!(session.process(frame(1), &|| true).err(), Some("cancelled"));
        assert_eq!(session.process(frame(1), &|| false).err(), Some("selection_changed"));
        assert!(matches!(session.process(LiveFrame::Reset, &|| true), Ok(LiveResult::Done)));
        assert_eq!(session.process(frame(1), &|| false).err(), Some("missing_contract"));
    }

    #[test]
    fn foreign_probe_cannot_produce_a_transcript_or_a_live_turn() {
        let mut rows = [probe(Mode::Offline), probe(Mode::Streaming)];
        profiles::describe(&mut rows);
        for row in &rows {
            assert_eq!(row["selectable"], false);
            assert_eq!(row["selection_reason"], "missing_release");
            assert!(row["profile_slug"].is_null());
            let selected = choice(row, json!({}));
            assert_eq!(profiles::resolve(&rows, &selected, None).unwrap_err(), "missing_release");
            assert!(slots::resolve::<slots::Tts>("fish_thinker", &rows, &selected, None).unwrap().is_none());
        }
        let file = choice(&rows[0], json!({}));
        assert!(matches!(slots::resolve::<slots::Asr>("fish_thinker", &rows, &file, None), Err("missing_release")));
        assert!(slots::resolve::<slots::Live>("fish_thinker", &rows, &file, None).is_err());
        assert!(matches!(LiveProfile::default().handler(&rows, rows[1]["route_id"].as_str().unwrap(), "asr"),
            Err(reason) if reason == "missing_release"));
    }

    #[test]
    fn missing_release_and_changed_target_never_fall_back() {
        let mut row = probe(Mode::Offline);
        row["installed"] = false.into();
        row["reason"] = "missing_release".into();
        let mut rows = [row];
        profiles::describe(&mut rows);
        let mut selected = choice(&rows[0], json!({}));
        assert_eq!(profiles::resolve(&rows, &selected, None).unwrap_err(), "missing_release");
        rows[0] = probe(Mode::Offline);
        rows[0]["targets"] = json!([
            {"targetId":"one","backend":"cpu","state":"ready","kind":"cpu"},
            {"targetId":"two","backend":"cpu","state":"ready","kind":"cpu"}
        ]);
        rows[0]["plannedTargetId"] = "two".into();
        profiles::describe(&mut rows);
        assert_eq!(profiles::resolve(&rows, &selected, None).unwrap_err(), "target_missing");
        selected.target_id = Some("one".into());
        assert_eq!(profiles::resolve(&rows, &selected, None).unwrap_err(), "target_conflict");
    }
}
