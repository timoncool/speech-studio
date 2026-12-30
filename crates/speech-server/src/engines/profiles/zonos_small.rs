use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::{Fields, Parameter, ProfileSelection, PromptText};
use acpp_server::{Mode, SpeechRequest};
use serde_json::{json, Value};

const FAMILY: &str = "zonos3_small";
const Q4: &str = "zonos3_small_q4_0";
const Q8: &str = "zonos3_small_q8_0";
const Q4_FILES: &[(&str, &str)] = &[
    ("backbone", "ZONOS3-Small-GGUF/backbone-q4_0.gguf"),
    ("refcomp", "ZONOS3-Small-GGUF/refcomp.gguf"),
    ("wave_encoder", "ZONOS3-Small-GGUF/wave-encoder.gguf"),
    ("decoder", "ZONOS3-Small-GGUF/zac.gguf"),
];
const Q8_FILES: &[(&str, &str)] = &[
    ("backbone", "ZONOS3-Small-GGUF/backbone-q8_0.gguf"),
    Q4_FILES[1], Q4_FILES[2], Q4_FILES[3],
];

pub(super) fn register() -> Vec<Registration> {
    let mut registrations = Vec::new();
    for (id, variant, files) in [(Q4, "q4_0", Q4_FILES), (Q8, "q8_0", Q8_FILES)] {
        for (task, mode, handler) in [
            ("tts", Mode::Streaming, Handler::Tts(|snapshot, cancelled| {
                if cancelled() { return Err("cancelled"); }
                let row = snapshot.selection.checked(None)?;
                let model = row["model"].as_str().ok_or("route_changed")?;
                if !matches(row) || row["task"] != "tts" { return Err("route_changed"); }
                Ok(Box::new(Small { model }))
            })),
            ("asr", Mode::Offline, Handler::Asr(|_, cancelled| {
                Err(if cancelled() { "cancelled" } else { "missing_contract" })
            })),
        ] {
            registrations.push(Registration {
                route: Route { engine: "audio.cpp", family: FAMILY, model: id, task, mode },
                unit: Unit::Model { id, variant, files },
                protocol: FAMILY, abi: "gguf", verify, handler,
            });
        }
    }
    registrations
}

pub(super) fn matches(row: &Value) -> bool {
    row["family"] == FAMILY && row["engine"] == "audio.cpp"
        && matches!(row["model"].as_str(), Some(Q4 | Q8))
        && matches!((row["task"].as_str(), row["mode"].as_str()),
            (Some("tts"), Some("streaming")) | (Some("asr"), Some("offline")))
}

pub(super) fn addresses(backend: &str) -> Vec<Value> {
    register().into_iter().map(|registration| {
        let r = registration.route;
        let mut row = crate::components::capabilities::route(r.engine, r.family, r.model, r.task, r.mode, false);
        row["planned_backend"] = backend.into();
        row["profile_params"] = rules(&row, |_, _| true);
        row["packages"] = json!([]);
        row["release_id"] = Value::Null;
        row["reason"] = "missing_release".into();
        row["packageReason"] = "missing_release".into();
        row
    }).collect()
}

pub(super) fn add_candidates(rows: &mut Vec<Value>) {
    for task in ["tts", "asr"] {
        let Some(backend) = rows.iter().find(|r| r["engine"] == "audio.cpp" && r["task"] == task
            && !matches(r)).and_then(|r| r["planned_backend"].as_str()) else { continue };
        for row in addresses(backend) {
            if row["task"] == task && !rows.iter().any(|r| r["model"] == row["model"] && r["task"] == task) {
                rows.push(row);
            }
        }
    }
}

pub(super) fn rules(row: &Value, has: impl Fn(&str, &str) -> bool) -> Value {
    let mut rules = if row["task"] == "tts" {
        json!({
            "session":{
                "voice_cache_slots":{"type":"integer","minimum":0,"maximum":u32::MAX},
                "stream_chunk_frames":{"type":"integer","minimum":1,"maximum":64}
            },
            "request":{
                "language":{"type":"string","text":true},
                "instruction":{"type":"string","text":true},
                "reference_text":{"type":"string","text":true},
                "pauses":{"type":"boolean"},
                "headroom_db":{"type":"number","minimum":0,"maximum":24},
                "seed":{"type":"integer","minimum":0,"maximum":u32::MAX}
            }
        })
    } else {
        json!({"session":{}, "request":{
            "instruction":{"type":"string","text":true},
            "pauses":{"type":"boolean"}, "speaker_labels":{"type":"boolean"},
            "target_language":{"type":"string","text":true}
        }})
    };
    for scope in ["session", "request"] {
        let names = format!("{scope}_params");
        rules[scope].as_object_mut().unwrap().retain(|key, _| has(&names, key));
    }
    rules
}

pub(super) fn combination(selection: &ProfileSelection, row: &Value) -> Check<()> {
    if !matches!(row["planned_backend"].as_str(), Some("cpu" | "cuda")) {
        return Err("backend_unavailable");
    }
    let request = &selection.request;
    if request.get("speaker_labels") == Some(&Parameter::Flag(true))
        && request.get("pauses") == Some(&Parameter::Flag(true)) {
        return Err("invalid_parameter");
    }
    if let Some(Parameter::Text(PromptText(language))) = request.get("language") {
        if language != "auto" { return Err("unsupported_language"); }
    }
    if let Some(Parameter::Text(PromptText(language))) = request.get("target_language") {
        if language.trim().is_empty() || !language.chars().all(|c| c.is_alphabetic() || c == ' ' || c == '-') {
            return Err("invalid_parameter");
        }
    }
    Ok(())
}

fn verify(row: &Value) -> Check<()> {
    let (variant, bytes) = match row["model"].as_str() {
        Some(Q4) => ("q4_0", 35_588_743_744u64),
        Some(Q8) => ("q8_0", 65_158_586_944u64),
        _ => return Err("route_changed"),
    };
    let mut selected = row["packages"].as_array().ok_or("missing_release")?.iter()
        .filter(|p| p["selected"] == true);
    let pkg = selected.next().ok_or("missing_release")?;
    if selected.next().is_some() || pkg["unitId"] != row["model"] || pkg["variant"] != variant
        || pkg["installed"] != true || pkg["busy"] == true || pkg["restartRequired"] == true
        || row["runningReleaseId"] != row["release_id"]
        || ["route_id", "release_id", "generation", "protocol", "abi", "files", "revision"]
            .iter().any(|&key| row[key] != pkg[key]) {
        return Err("package_incompatible");
    }
    if row["restartRequired"] == true || !row["pendingTargetId"].is_null()
        || pkg["targetId"] != row["plannedTargetId"] || row["runningTargetId"] != row["plannedTargetId"] {
        return Err("target_conflict");
    }
    if let Some(targets) = row["targets"].as_array() {
        if row["revision"].as_str().is_none_or(str::is_empty) {
            return Err("target_missing");
        }
        let card = targets.iter().find(|t| t["targetId"] == row["plannedTargetId"]).ok_or("target_missing")?;
        let required = card["requiredBytes"].as_u64().filter(|n| *n > 0).ok_or("memory_unknown")?;
        if card["availableBytes"].as_u64().ok_or("memory_unknown")? < required {
            return Err(if card["kind"] == "cpu" { "insufficient_ram" } else { "insufficient_vram" });
        }
    } else if !row["plannedTargetId"].is_null() || !row["requestedTargetId"].is_null() {
        return Err("target_missing");
    }
    let files = row["files"].as_array().ok_or("artifact_missing")?;
    if files.len() != 4 || Q4_FILES.iter().zip([bytes, 510_290_176, 436_806_688, 2_199_903_264])
        .any(|(&(role, _), size)| !files.iter().any(|f|
            f["role"] == role && f["bytes"] == size && f["missing"] == false)) {
        return Err("artifact_missing");
    }
    if row["task"] == "asr" || !row["request_params"].as_array().is_some_and(|keys|
        ["language", "text_normalization"].iter().all(|key| keys.contains(&json!(key)))) {
        return Err("missing_contract");
    }
    Ok(())
}

struct Small {
    model: &'static str,
}

impl Session<Tts> for Small {
    fn process(&mut self, (mut request, mut fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if request.model != self.model { return Err("route_changed"); }
        if !request.options.is_empty() { return Err("invalid_parameter"); }
        let rules = rules(&json!({"task":"tts"}), |_, _| true);
        super::validate(&fields, &rules["request"], "unknown_request_parameter")?;
        if let Some(Parameter::Text(PromptText(language))) = fields.remove("language") {
            if language != "auto" { return Err("unsupported_language"); }
        }
        if let Some(Parameter::Text(PromptText(text))) = fields.remove("reference_text") {
            if request.reference_text.as_ref().is_some_and(|existing| existing != &text) {
                return Err("invalid_parameter");
            }
            request.reference_text = Some(text);
        }
        if request.reference_text.is_some() && request.voice_ref.is_none() {
            return Err("invalid_parameter");
        }
        // The studio already prepared the text, including Russian, which has no normalizer here.
        request.language = None;
        request.options = fields.into_iter().map(|(k, v)| (k, json!(v))).collect();
        request.options.insert("text_normalization".into(), json!(false));
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots};

    fn fixture(model: &str, task: &str) -> (Value, ProfileSelection) {
        let mut row = addresses("cpu").into_iter().find(|r| r["model"] == model && r["task"] == task).unwrap();
        let id = profiles::route_id(&row);
        let (variant, bytes) = if model == Q4 { ("q4_0", 35_588_743_744u64) } else { ("q8_0", 65_158_586_944u64) };
        let files = json!([
            {"role":"backbone","bytes":bytes,"missing":false},
            {"role":"refcomp","bytes":510290176,"missing":false},
            {"role":"wave_encoder","bytes":436806688,"missing":false},
            {"role":"decoder","bytes":2199903264u64,"missing":false}
        ]);
        row["files"] = files.clone();
        row["backend"] = "cpu".into();
        row["reason"] = Value::Null;
        row["packageReason"] = Value::Null;
        for key in ["available","installed","running","usable"] { row[key] = true.into(); }
        row["protocol"] = FAMILY.into();
        row["abi"] = "gguf".into();
        row["generation"] = "g1".into();
        row["release_id"] = "fixture".into();
        row["runningReleaseId"] = "fixture".into();
        row["session_params"] = json!(["voice_cache_slots","stream_chunk_frames"]);
        row["request_params"] = json!(["language","text_normalization","instruction","reference_text",
            "pauses","headroom_db","speaker_labels","target_language"]);
        row["packages"] = json!([{
            "selected":true,"installed":true,"generation":"g1","release_id":"fixture","unitId":model,
            "route_id":id,"files":files,"variant":variant,"protocol":FAMILY,"abi":"gguf"
        }]);
        profiles::describe(std::slice::from_mut(&mut row));
        let selection = serde_json::from_value(json!({"route_id":id})).unwrap();
        (row, selection)
    }

    fn phrase(model: &str) -> SpeechRequest {
        SpeechRequest {
            model: model.into(), input: "Два слова".into(), language: Some("ru".into()),
            voice_ref: None, reference_text: None, options: Default::default(), stall: std::time::Duration::from_secs(1),
        }
    }

    #[test]
    fn variants_clone_and_plain_speech_are_isolated() {
        let (a, _) = fixture(Q4, "tts");
        let (b, _) = fixture(Q8, "tts");
        let rows = [a,b];
        for row in &rows {
            assert_eq!(row["profile_slug"], "zonos_small");
            let model = row["model"].as_str().unwrap();
            let mut selection: ProfileSelection = serde_json::from_value(json!({
                "route_id":row["route_id"],"session":{"voice_cache_slots":0,"stream_chunk_frames":64},
                "request":{"language":"auto","instruction":"soft","reference_text":"sample","pauses":true,"headroom_db":3.5}
            })).unwrap();
            let bound = slots::resolve::<Tts>("zonos_small", &rows, &selection, None).unwrap().unwrap();
            assert!(bound.open(&|| true).is_err());
            let mut session = bound.open(&|| false).unwrap();
            let mut request = phrase(model);
            request.voice_ref = Some(acpp_server::VoiceRef::Path("sample.wav".into()));
            let clone = session.process((request, selection.request.clone()), &|| false).unwrap();
            assert_eq!(clone.reference_text.as_deref(), Some("sample"));
            assert!(clone.voice_ref.is_some());
            assert_eq!(json!(clone.options), json!({"instruction":"soft","pauses":true,"headroom_db":3.5,"text_normalization":false}));
            let key = selection.model_key(model).unwrap();
            selection.request.clear();
            assert_eq!(key, selection.model_key(model).unwrap());
            selection.session.clear();
            assert_ne!(key, selection.model_key(model).unwrap());
            let plain = session.process((phrase(model), Fields::new()), &|| false).unwrap();
            assert_eq!(plain.input, "Два слова");
            assert_eq!(plain.language, None);
            assert_eq!(json!(plain.options), json!({"text_normalization":false}));
            assert!(session.process((phrase("zonos3_mini_ptq"), Fields::new()), &|| false).is_err());
            assert!(session.process((phrase(model), Fields::new()), &|| true).is_err());
        }
    }

    #[test]
    fn stale_release_and_each_incomplete_bundle_are_rejected() {
        let (row, selection) = fixture(Q8, "tts");
        let mut rows = [row];
        let bound = slots::resolve::<Tts>("zonos_small", &rows, &selection, None).unwrap().unwrap();
        rows[0]["generation"] = "g2".into();
        assert_eq!(bound.open_checked(&rows, &|| false).err(), Some("generation_changed"));
        rows[0]["generation"] = "g1".into();
        for index in 0..4 {
            let mut incomplete = rows.clone();
            incomplete[0]["files"][index]["missing"] = true.into();
            incomplete[0]["packages"][0]["files"][index]["missing"] = true.into();
            assert_eq!(profiles::resolve(&incomplete, &selection, None).unwrap_err(), "artifact_missing");
        }
        rows[0]["packages"][0]["unitId"] = Q4.into();
        assert_eq!(profiles::resolve(&rows, &selection, None).unwrap_err(), "package_incompatible");
        rows[0]["packages"][0]["unitId"] = Q8.into();
        rows[0]["packages"][0]["release_id"] = "foreign".into();
        assert_eq!(profiles::resolve(&rows, &selection, None).unwrap_err(), "package_incompatible");
    }

    #[test]
    fn offline_only_and_no_unverified_artifact_or_session_options() {
        let (mut row, mut selection) = fixture(Q4, "asr");
        assert_eq!(row["selection_reason"], "missing_contract");
        selection.request = serde_json::from_value(json!({"speaker_labels":true,"pauses":true})).unwrap();
        assert_eq!(selection.checked(None).unwrap_err(), "invalid_parameter");
        selection.request.remove("pauses");
        assert!(selection.checked(None).is_ok());
        row["mode"] = "streaming".into();
        selection.route_id = profiles::route_id(&row);
        assert!(selection.checked(None).is_err());
        let (_, selection) = fixture(Q4, "tts");
        for request in [json!({"encode_reference_only":true}), json!({"reference_latents_file":"bad.npy"}),
            json!({"headroom_db":25}), json!({"language":"ru"}), json!({"speaker_labels":true})] {
            let parsed = serde_json::from_value::<ProfileSelection>(json!({"route_id":selection.route_id,"request":request}));
            assert!(parsed.is_err() || parsed.unwrap().checked(Some(Q4)).is_err());
        }
        let mut invalid = selection;
        invalid.session.insert("stream_chunk_frames".into(), Parameter::Integer(65));
        assert!(invalid.checked(Some(Q4)).is_err());
    }

    #[test]
    fn memory_and_target_are_rechecked_before_opening() {
        let (mut row, mut selection) = fixture(Q4, "tts");
        let first = format!("t1-{}", "a".repeat(64));
        let second = format!("t1-{}", "b".repeat(64));
        selection.target_id = Some(first.clone());
        row["revision"] = "revision-a".into();
        row["packages"][0]["revision"] = "revision-a".into();
        row["packages"][0]["targetId"] = json!(first);
        for key in ["plannedTargetId", "requestedTargetId", "runningTargetId"] {
            row[key] = json!(first);
        }
        assert_eq!(profiles::resolve(std::slice::from_ref(&row), &selection, None).unwrap_err(), "target_missing");
        let mut rows = [row];
        rows[0]["targets"] = json!([
            {"targetId":first,"backend":"cpu","kind":"cpu","state":"ready","requiredBytes":100,"availableBytes":100},
            {"targetId":second,"backend":"cpu","kind":"cpu","state":"ready","requiredBytes":100,"availableBytes":200}
        ]);
        let bound = slots::resolve::<Tts>("zonos_small", &rows, &selection, None).unwrap().unwrap();
        rows[0]["targets"][0]["availableBytes"] = Value::Null;
        assert_eq!(bound.open_checked(&rows, &|| false).err(), Some("memory_unknown"));
        rows[0]["targets"][0]["availableBytes"] = json!(99);
        assert_eq!(bound.open_checked(&rows, &|| false).err(), Some("insufficient_ram"));
        rows[0]["targets"][0]["availableBytes"] = json!(100);
        assert!(bound.open_checked(&rows, &|| false).is_ok());
        rows[0]["plannedTargetId"] = json!(second);
        assert_eq!(bound.open_checked(&rows, &|| false).err(), Some("target_conflict"));
    }

    #[test]
    fn inventory_is_not_a_release() {
        let root = tempfile::tempdir().unwrap();
        let mut rows = addresses("cpu");
        profiles::describe(rows.as_mut_slice());
        assert_eq!(rows.len(), 4);
        for model in [Q4, Q8] {
            for (task, mode) in [("tts", "streaming"), ("asr", "offline")] {
                assert_eq!(rows.iter().filter(|row| row["model"] == model && row["task"] == task
                    && row["mode"] == mode && row["family"] == FAMILY).count(), 1);
            }
        }
        for row in &rows {
            assert_eq!(row["selectable"], false);
            assert_eq!(row["selection_reason"], "missing_release");
            assert!(row["release_id"].is_null());
            assert_eq!(row["packages"], json!([]));
            assert_eq!(row["installed"], false);
            assert_eq!(row["running"], false);
            assert_eq!(row["usable"], false);
            if row["task"] == "tts" {
                let selection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
                assert_eq!(profiles::synthesis::Session::capture(root.path(), root.path(),
                    row["model"].as_str().unwrap(), &selection).err().as_deref(), Some("missing_release"));
            }
        }
    }
}
