use super::slots::{ConfuciusDecoder as Decoder, ConfuciusHypothesis as Hypothesis};
use super::slots::{Cancel, Check, Handler, Live, LiveFrame, LiveResult, Registration, Route, Session, Unit};
use super::{Parameter, ProfileSelection, ProfileSnapshot, PromptText};
use acpp_server::Mode;
use serde_json::{json, Value};

pub(super) const FAMILY: &str = "confucius4_r2t2";
pub(super) const MODELS: &[&str] = &[
    "confucius4_r2t2_0_6b_q6_k",
    "confucius4_r2t2_0_6b_iq4_xs",
    "confucius4_r2t2_q4_k_m",
    "confucius4_r2t2_q3_k_m",
    "confucius4_r2t2_q8_0",
    "confucius4_r2t2_f16",
];

const LANGUAGES: &[&str] = &[
    "zh", "en", "yue", "ar", "de", "fr", "es", "pt", "id", "it", "ko", "ru", "th", "vi", "ja",
    "tr", "hi", "ms", "nl", "sv", "da", "fi", "pl", "cs", "fil", "fa", "el", "hu", "mk", "ro",
];

pub(super) fn matches(row: &Value) -> bool {
    row["engine"] == "audio.cpp" && row["family"] == FAMILY && row["task"] == "asr"
        && row["model"].as_str().is_some_and(|id| MODELS.contains(&id))
        && matches!(row["mode"].as_str(), Some("offline" | "streaming"))
}

pub(super) fn register() -> Vec<Registration> {
    let mut registrations = Vec::new();
    for &model in MODELS {
        for mode in [Mode::Offline, Mode::Streaming] {
            let handler = if mode == Mode::Streaming {
                Handler::Live(|profile, cancelled| {
                    if cancelled() { return Err("cancelled"); }
                    Ok(Box::new(Stream {
                        profile: profile.clone(), decoder: None, stable: String::new(), language: None,
                    }))
                })
            } else {
                Handler::Asr(|_, cancelled| Err(if cancelled() { "cancelled" } else { "missing_release" }))
            };
            registrations.push(Registration {
                route: Route { engine: "audio.cpp", family: FAMILY, model, task: "asr", mode },
                unit: Unit::Unavailable,
                protocol: "",
                abi: "",
                verify: |_| Err("missing_release"),
                handler,
            });
        }
    }
    registrations
}

pub(super) fn rules(row: &Value, has: impl Fn(&str, &str) -> bool) -> Value {
    let mut schema = json!({"session": {}, "request": {}});
    if has("request_params", "language") {
        schema["request"]["language"] = json!({"type":"string"});
    }
    let live = row["mode"] == "streaming";
    let scope = if live { "session" } else { "request" };
    if has(if live { "session_params" } else { "request_params" }, "max_tokens") {
        schema[scope]["max_tokens"] = json!({"type":"integer","minimum":1,"maximum":i32::MAX});
    }
    if live {
        if has("session_params", "chunk_size_ms") {
            schema["session"]["chunk_size_ms"] = json!({"type":"number","minimum":80,"maximum":2000});
        }
        for key in ["unfixed_chunk_num", "unfixed_token_num"] {
            if has("session_params", key) {
                schema["session"][key] = json!({"type":"integer","minimum":0,"maximum":i32::MAX});
            }
        }
        if has("session_params", "rollback_punctuation") {
            schema["session"]["rollback_punctuation"] = json!({"type":"boolean"});
        }
    }
    schema
}

pub(super) fn validate(selection: &ProfileSelection, row: &Value) -> Check<()> {
    if !matches(row) { return Err("route_changed"); }
    if selection.resource.is_some() { return Err("resource_unverified"); }
    if let Some(target) = &selection.target_id {
        let targets = row["targets"].as_array().ok_or("target_missing")?;
        let mut requested = targets.iter().filter(|item| item["targetId"] == target.as_str());
        let device = requested.next().ok_or("target_missing")?;
        if requested.next().is_some() || row["requestedTargetId"] != target.as_str()
            || (device["kind"] != "auto" && row["plannedTargetId"] != target.as_str()) {
            return Err("target_conflict");
        }
        if device["state"] != "ready" || !device["reason"].is_null() {
            return Err("target_missing");
        }
    }
    selection.check_fields(&super::parameter_rules(row, |_, _| true))?;
    if let Some(Parameter::Text(PromptText(lang))) = selection.request.get("language") {
        if !matches!(lang.as_str(), "auto" | "Auto") && !LANGUAGES.contains(&lang.as_str()) {
            return Err("unsupported_language");
        }
    }
    Ok(())
}

struct Stream {
    profile: ProfileSnapshot,
    decoder: Option<Box<dyn Decoder>>,
    stable: String,
    language: Option<String>,
}

impl Session<Live> for Stream {
    fn process(&mut self, input: LiveFrame, cancelled: Cancel<'_>) -> Check<LiveResult> {
        if matches!(input, LiveFrame::Reset) {
            self.decoder = None;
            self.stable.clear();
            self.language = None;
            return Ok(LiveResult::Done);
        }
        let active = self.decoder.take();
        if cancelled() { return Err("cancelled"); }
        match input {
            LiveFrame::OpenConfucius { profile, mut decoder } => {
                if active.is_some() || profile != self.profile { return Err("route_changed"); }
                decoder.open(&profile.selection.session, &profile.selection.request, cancelled)?;
                if cancelled() { return Err("cancelled"); }
                self.stable.clear();
                self.language = None;
                self.decoder = Some(decoder);
                Ok(LiveResult::Done)
            }
            LiveFrame::Recognize { pcm16k, lang } => {
                let mut decoder = active.ok_or("stream_closed")?;
                if pcm16k.iter().any(|sample| !sample.is_finite()) { return Err("invalid_frame"); }
                if !matches!(lang.as_str(), "" | "auto" | "Auto") && !LANGUAGES.contains(&lang.as_str()) {
                    return Err("unsupported_language");
                }
                let language = match self.profile.selection.request.get("language") {
                    Some(Parameter::Text(PromptText(selected))) if !matches!(selected.as_str(), "auto" | "Auto") => {
                        if !matches!(lang.as_str(), "" | "auto" | "Auto") && selected != &lang {
                            return Err("language_changed");
                        }
                        selected.as_str()
                    }
                    _ if matches!(lang.as_str(), "" | "auto" | "Auto") => "Auto",
                    _ => lang.as_str(),
                };
                if self.language.as_deref().is_some_and(|previous| previous != language) {
                    return Err("language_changed");
                }
                let Hypothesis { text, stable_bytes } = decoder.feed(&pcm16k, language, cancelled)?;
                if cancelled() { return Err("cancelled"); }
                let prefix = text.get(..stable_bytes).ok_or("invalid_frame")?;
                if !prefix.starts_with(&self.stable) || text.contains('\0') { return Err("invalid_frame"); }
                // A token can end inside a word. Keep that word revisable until a boundary arrives.
                let fixed = if text[stable_bytes..].starts_with(char::is_alphanumeric) || stable_bytes == text.len() {
                    prefix.trim_end_matches(char::is_alphanumeric)
                } else {
                    prefix
                };
                if fixed.len() > self.stable.len() { self.stable = fixed.to_owned(); }
                self.language.get_or_insert_with(|| language.to_owned());
                self.decoder = Some(decoder);
                Ok(LiveResult::Text(text, Vec::new()))
            }
            LiveFrame::Flush => {
                let text = active.ok_or("stream_closed")?.finish(cancelled)?;
                if cancelled() { return Err("cancelled"); }
                if !text.starts_with(&self.stable) || text.contains('\0') { return Err("invalid_frame"); }
                self.stable.clear();
                Ok(LiveResult::Text(text, Vec::new()))
            }
            _ => Err("unsupported_stage"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn selection(row: &Value, session: Value, request: Value) -> ProfileSelection {
        serde_json::from_value(json!({"route_id":profiles::route_id(row), "session":session, "request":request})).unwrap()
    }

    fn candidate(mode: &str) -> Value {
        json!({"engine":"audio.cpp","family":FAMILY,"task":"asr","mode":mode,"model":MODELS[0]})
    }

    #[test]
    fn inventory_and_resolvers_refuse_all_unreleased_models() {
        let mut rows = Vec::new();
        slots::add_unavailable_listening(&mut rows);
        profiles::describe(&mut rows);
        let mut seen = std::collections::BTreeSet::new();
        for row in rows.iter().filter(|row| matches(row)) {
            let selected = selection(row, json!({}), json!({}));
            assert!(seen.insert(selected.route_id.clone()));
            assert_eq!(row["profile_slug"], "confucius");
            assert_eq!(row["selection_reason"], "missing_release");
            assert_eq!(row["selectable"], false);
            assert_eq!(row["packages"], json!([]));
            assert_eq!(profiles::resolve(&rows, &selected, None).unwrap_err(), "missing_release");
            if row["mode"] == "offline" {
                assert_eq!(selected.checked(None).unwrap_err(), "missing_release");
                assert_eq!(slots::resolve::<slots::Asr>("confucius", &rows, &selected, None).err(), Some("missing_release"));
                assert!(slots::resolve::<Live>("confucius", &rows, &selected, None).unwrap().is_none());
            } else {
                assert_eq!(row["live_reason"], "missing_release");
                assert_eq!(profiles::LiveProfile::default().handler(&rows, &selected.route_id, "asr").err().as_deref(),
                    Some("missing_release"));
            }
        }
        assert_eq!(seen.len(), MODELS.len() * 2);
    }

    #[test]
    fn a_foreign_release_target_or_tts_cannot_supply_the_decoder() {
        let mut row = candidate("offline");
        let mut selected = selection(&row, json!({}), json!({}));
        row["route_id"] = json!(selected.route_id);
        row["release_id"] = json!("foreign");
        row["running"] = json!(true);
        row["usable"] = json!(true);
        assert_eq!(profiles::resolve(&[row.clone()], &selected, None).unwrap_err(), "missing_release");
        selected.target_id = Some("other".into());
        assert_eq!(profiles::resolve(&[row.clone()], &selected, None).unwrap_err(), "target_missing");
        row["task"] = json!("tts");
        assert!(slots::resolve::<slots::Asr>("confucius", &[row], &selected, None).unwrap().is_none());
    }

    #[tokio::test]
    async fn listen_update_rejects_unreleased_asr_without_replacing_the_saved_project() {
        use axum::{body::{to_bytes, Body}, http::Request, routing::{post, put}, Router};
        use crate::listening::{self, ListenProject, TEST_LISTEN_API};
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let pid = "recording1";
        let project = ListenProject::new("Test", "source.wav", "local");
        listening::save(&state.workspace, pid, &project).unwrap();
        let path = listening::project_dir(&state.workspace, pid).join("project.json");
        let before = std::fs::read(&path).unwrap();
        let api = Router::new().route("/listen/{pid}", put(listening::http::put)).with_state(state);
        let mcp = Router::new().route("/mcp", post(crate::mcp::handle_http));
        let mut rows = Vec::new();
        slots::add_unavailable_listening(&mut rows);
        let row = rows.iter().find(|row| matches(row) && row["mode"] == "offline").unwrap();
        let mut edits = json!(project);
        edits["settings"]["profiles"] = json!({"asr":selection(row, json!({}), json!({"language":"ru"}))});
        let message = json!({"jsonrpc":"2.0","id":17,"method":"tools/call","params":{
            "name":"listen_update","arguments":{"pid":pid,"project":edits}
        }});
        let request = Request::post("/mcp").header("host","127.0.0.1").header("content-type","application/json")
            .body(Body::from(message.to_string())).unwrap();
        let response = TEST_LISTEN_API.scope(api, mcp.oneshot(request)).await.unwrap();
        let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("missing_release"), "{reply}");
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn cards_on_one_backend_are_not_interchangeable() {
        let mut row = candidate("streaming");
        row["targets"] = json!([
            {"targetId":"first","kind":"gpu","backend":"cuda","state":"ready"},
            {"targetId":"second","kind":"gpu","backend":"cuda","state":"ready"}
        ]);
        row["requestedTargetId"] = json!("first");
        row["plannedTargetId"] = json!("first");
        let mut selected = selection(&row, json!({}), json!({"language":"en"}));
        selected.target_id = Some("first".into());
        assert_eq!(validate(&selected, &row), Ok(()));
        row["plannedTargetId"] = json!("second");
        assert_eq!(validate(&selected, &row), Err("target_conflict"));
        selected.target_id = Some("absent".into());
        assert_eq!(validate(&selected, &row), Err("target_missing"));
    }

    #[test]
    fn offline_and_live_budgets_are_distinct_and_only_probed_keys_are_exposed() {
        let offline = candidate("offline");
        let live = candidate("streaming");
        for tokens in [1, 4096] {
            let choice = selection(&offline, json!({}), json!({"language":"ru","max_tokens":tokens}));
            assert_eq!(validate(&choice, &offline), Ok(()));
            assert_eq!(validate(&choice, &live), Err("unknown_request_parameter"));
        }
        let probed = profiles::parameter_rules(&live, |scope, key| scope == "session_params" && key == "chunk_size_ms");
        assert_eq!(probed, json!({"session":{"chunk_size_ms":{"type":"number","minimum":80,"maximum":2000}},"request":{}}));
        for (invalid, reason) in [
            (json!({"max_tokens":0}), "invalid_parameter"),
            (json!({"language":"xx"}), "unsupported_language"),
            (json!({"batch":true}), "unknown_request_parameter"),
            (json!({"path":1}), "unknown_request_parameter"),
        ] {
            assert_eq!(validate(&selection(&offline, json!({}), invalid), &offline), Err(reason));
        }
        let invalid = json!({"route_id":profiles::route_id(&offline),"request":{"path":"x"}});
        assert_eq!(serde_json::from_value::<ProfileSelection>(invalid).unwrap_err().to_string(), "invalid_parameter");
        for invalid in [json!({"chunk_size_ms":79.9}), json!({"chunk_size_ms":2001}), json!({"rollback_punctuation":1})] {
            assert_eq!(validate(&selection(&live, invalid, json!({})), &live), Err("invalid_parameter"));
        }
    }

    struct Synthetic {
        events: std::collections::VecDeque<(&'static str, usize)>,
        final_text: &'static str,
        switched: Arc<AtomicBool>,
    }

    impl Decoder for Synthetic {
        fn open(&mut self, session: &profiles::Fields, request: &profiles::Fields, _: Cancel<'_>) -> Check<()> {
            assert_eq!(json!(session), json!({"chunk_size_ms":320.5,"unfixed_chunk_num":2,
                "unfixed_token_num":5,"rollback_punctuation":false,"max_tokens":32}));
            assert_eq!(json!(request), json!({"language":"auto"}));
            Ok(())
        }

        fn feed(&mut self, pcm: &[f32], language: &str, _: Cancel<'_>) -> Check<Hypothesis> {
            assert_eq!(language, "ru");
            assert_eq!(pcm, &[0.25; 16]);
            let (text, stable_bytes) = self.events.pop_front().unwrap();
            if text == "late" { self.switched.store(true, Ordering::Release); }
            Ok(Hypothesis { text: text.into(), stable_bytes })
        }

        fn finish(self: Box<Self>, _: Cancel<'_>) -> Check<String> {
            Ok(self.final_text.into())
        }
    }

    fn open(events: Vec<(&'static str, usize)>, final_text: &'static str) -> (Box<dyn Session<Live>>, Arc<AtomicBool>) {
        let row = candidate("streaming");
        let selection = selection(&row, json!({"chunk_size_ms":320.5,"unfixed_chunk_num":2,
            "unfixed_token_num":5,"rollback_punctuation":false,"max_tokens":32}), json!({"language":"auto"}));
        validate(&selection, &row).unwrap();
        let profile = ProfileSnapshot { selection, binding: json!(["test"]), actual_device: json!("cpu") };
        let registration = register().into_iter().find(|r| r.route.mode == Mode::Streaming).unwrap();
        let Handler::Live(plan) = registration.handler else { panic!() };
        let mut stream = plan(&profile, &|| false).unwrap();
        let switched = Arc::new(AtomicBool::new(false));
        let decoder = Box::new(Synthetic { events: events.into(), final_text, switched: switched.clone() });
        stream.process(LiveFrame::OpenConfucius { profile, decoder }, &|| false).unwrap();
        (stream, switched)
    }

    fn frame() -> LiveFrame {
        LiveFrame::Recognize { lang: "ru".into(), pcm16k: vec![0.25; 16] }
    }

    #[test]
    fn revisable_words_and_punctuation_use_full_hypotheses_without_fake_timestamps() {
        let (mut stream, _) = open(vec![("Прив", "Прив".len()), ("Привет, wor", "Привет".len()),
            ("Привет! world?", "Привет! ".len())], "Привет! world.");
        for expected in ["Прив", "Привет, wor", "Привет! world?", "Привет! world."] {
            let input = if expected.ends_with('.') { LiveFrame::Flush } else { frame() };
            let LiveResult::Text(text, times) = stream.process(input, &|| false).unwrap() else { panic!() };
            assert_eq!(text, expected);
            assert!(times.is_empty());
        }
        assert_eq!(stream.process(LiveFrame::Flush, &|| false).err(), Some("stream_closed"));
    }

    #[test]
    fn a_language_switch_cannot_continue_a_previous_hypothesis() {
        let (mut stream, _) = open(vec![("Привет,", "Привет,".len())], "");
        stream.process(frame(), &|| false).unwrap();
        let changed = LiveFrame::Recognize { pcm16k: vec![0.25; 16], lang: "en".into() };
        assert_eq!(stream.process(changed, &|| false).err(), Some("language_changed"));
        assert_eq!(stream.process(LiveFrame::Flush, &|| false).err(), Some("stream_closed"));
    }

    #[test]
    fn stale_results_invalid_utf8_offsets_and_prefix_rewrites_are_rejected() {
        let (mut stream, switched) = open(vec![("late", 0)], "");
        assert_eq!(stream.process(frame(), &|| switched.load(Ordering::Acquire)).err(), Some("cancelled"));
        stream.process(LiveFrame::Reset, &|| true).unwrap();
        assert_eq!(stream.process(frame(), &|| false).err(), Some("stream_closed"));
        let (mut stream, _) = open(vec![("да", 1)], "");
        assert_eq!(stream.process(frame(), &|| false).err(), Some("invalid_frame"));
        let (mut stream, _) = open(vec![("yes, на", 5)], "no");
        stream.process(frame(), &|| false).unwrap();
        assert_eq!(stream.process(LiveFrame::Flush, &|| false).err(), Some("invalid_frame"));
    }
}
