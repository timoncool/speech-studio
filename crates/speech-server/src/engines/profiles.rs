use serde::{Deserialize, Serialize};
#[cfg(speech_profile = "index_tail")]
pub(crate) use index_tail::{entry as index_entry, Model as IndexModel, MODEL as INDEX_MODEL, PACKAGE as INDEX_PACKAGE, MEMBER as INDEX_MEMBER};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub(crate) mod packages;
pub(crate) mod slots;
pub(crate) mod analysis;
use analysis::{with_asr_server, with_analysis_server};
#[cfg(speech_profile = "tcpp_unified")]
pub(crate) use tcpp_unified::UnifiedSettings;
#[cfg(speech_profile = "deformer")]
pub(crate) use deformer::{instrument_options, INSTRUMENT_MODELS, STEM_IDS};
pub(crate) use delta_giga_asr::GigaSettings;
#[cfg(speech_profile = "beat")]
pub(crate) use beat::{beat_route, Marker};
#[cfg(speech_profile = "sidon")]
pub(crate) use sidon::sidon_route;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LiveInput {
    #[default]
    Default,
    HalfDuplex,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiveProfile {
    pub input: Option<LiveInput>,
    pub cleanup: Option<String>,
    pub asr: Option<String>,
    pub turn: Option<String>,
    #[serde(default)]
    pub settings: BTreeMap<String, ProfileSelection>,
}

struct GigaLive;

impl slots::Session<slots::Live> for GigaLive {
    fn process(&mut self, input: slots::LiveFrame, cancelled: slots::Cancel<'_>) -> slots::Check<slots::LiveResult> {
        use slots::{LiveFrame, LiveResult};
        match input {
            LiveFrame::Reset | LiveFrame::Flush => Ok(LiveResult::Done),
            LiveFrame::OpenAsr { server, model, lang, .. } => {
                if cancelled() { return Err("cancelled"); }
                Ok(LiveResult::Opened(server.live_asr(model, &lang, None).map_err(|e| super::acpp::localize(&e))))
            }
            _ => Err("unsupported_stage"),
        }
    }
}

struct SmartTurn;

impl slots::Session<slots::Live> for SmartTurn {
    fn process(&mut self, input: slots::LiveFrame, cancelled: slots::Cancel<'_>) -> slots::Check<slots::LiveResult> {
        use slots::{LiveFrame, LiveResult};
        match input {
            LiveFrame::Reset | LiveFrame::Flush => Ok(LiveResult::Done),
            LiveFrame::Turn { pcm16k, root, models, threshold, held, stop } => {
                if cancelled() { return Err("cancelled"); }
                Ok(LiveResult::Turn(super::acpp::turn_finished(&root, &models, &pcm16k,
                    threshold, &stop, held).map(|(finished, _)| finished)))
            }
            _ => Err("unsupported_stage"),
        }
    }
}

impl LiveProfile {
    fn builtin(row: &Value) -> Option<slots::Handler> {
        if !registered(row) { return None; }
        match row["task"].as_str()? {
            "asr" if row["mode"] == json!(acpp_server::Mode::Streaming)
                && super::acpp::SERVER_ASR.iter().filter_map(|id| super::acpp::live_id(id))
                    .any(|model| row["model"] == model) =>
                Some(slots::Handler::Live(|_, _| Ok(Box::new(GigaLive)))),
            "turn" if row["model"] == super::acpp::SMART_TURN =>
                Some(slots::Handler::Live(|_, _| Ok(Box::new(SmartTurn)))),
            _ => None,
        }
    }

    pub(crate) fn handler<'a>(&self, routes: &'a [Value], id: &str, task: &str)
        -> Result<(&'a Value, ProfileSnapshot, slots::Plan<slots::Live>), String>
    {
        use slots::{Live, Task};
        let row = routes.iter().find(|r| r["route_id"] == id).ok_or("route_missing")?;
        if row["task"] != task || (task != "turn" && row["mode"] != "streaming") {
            return Err("unsupported_mode".into());
        }
        let mut selection = self.settings.get(task).cloned().unwrap_or_else(|| ProfileSelection {
            route_id: id.into(), session: Fields::new(), request: Fields::new(), resource: None, target_id: None,
        });
        if selection.route_id != id || selection.target_id.is_some() || selection.resource.is_some() {
            return Err("route_changed".into());
        }
        selection.target_id = row["requestedTargetId"].as_str().map(String::from);
        if row["family"] == "gigaam_asr" && row["packages"].is_array()
            && (row["profile_slug"] != "delta_giga_asr" || row["profile_stage"] != "live") {
            return Err("missing_contract".into());
        }
        if row["profile_stage"] == "live" || !registered(row)
            || (task == "turn" && row["model"] == super::acpp::SMART_TURN && row["packages"].is_array()) {
            let (snapshot, plan) = slots::live_handler(routes, row, &selection)?;
            return Ok((row, snapshot, plan));
        }
        let handler = Self::builtin(row).ok_or("missing_contract")?;
        let snapshot = resolve_with(routes, &selection, None, registered)?;
        Ok((row, snapshot, Live::plan(&handler).ok_or("missing_contract")?))
    }

    pub(crate) fn route<'a>(routes: &'a [Value], id: &str, task: &str) -> Result<&'a Value, String> {
        let row = routes.iter().find(|r| r["route_id"] == id).ok_or("route_missing")?;
        if row["task"] != task || Self::builtin(row).is_none() {
            return Err("unsupported_mode".into());
        }
        let selection = ProfileSelection {
            route_id: id.into(), session: Fields::new(), request: Fields::new(), resource: None,
            target_id: row["requestedTargetId"].as_str().map(String::from),
        };
        resolve_with(routes, &selection, None, registered)?;
        Ok(row)
    }
}

macro_rules! profiles {
    ($($module:ident => $slug:literal),+ $(,)?) => {
        $(
            #[cfg(speech_profile = $slug)]
            mod $module;
        )+
        #[cfg(test)]
        const MODULES: &[(&str, &str)] = &[$((stringify!($module), $slug)),+];

        fn registrations() -> Vec<(&'static str, Vec<slots::Registration>)> {
            vec![$(
                #[cfg(speech_profile = $slug)]
                ($slug, $module::register()),
            )+]
        }
    };
}

profiles! {
    beat => "beat",
    chotu => "chotu",
    confucius => "confucius",
    crisper => "crisper",
    deformer => "deformer",
    delta_audio8 => "delta_audio8",
    delta_cohere => "delta_cohere",
    delta_drama => "delta_drama",
    delta_giga_asr => "delta_giga_asr",
    delta_higgs => "delta_higgs",
    delta_nemo_diar => "delta_nemo_diar",
    delta_qwen => "delta_qwen",
    drama_nv => "drama_nv",
    fish_atd => "fish_atd",
    fish_thinker => "fish_thinker",
    fluid => "fluid",
    giga_vad => "giga_vad",
    gigaedge => "gigaedge",
    gradium => "gradium",
    haru => "haru",
    index_tail => "index_tail",
    irodori => "irodori",
    longcat => "longcat",
    meanvc2 => "meanvc2",
    neutts => "neutts",
    overtone => "overtone",
    pocket => "pocket",
    reuse => "reuse",
    rvc => "rvc",
    seed_vc => "seed_vc",
    sidon => "sidon",
    spk => "spk",
    tcpp_cohere => "tcpp_cohere",
    tcpp_sava => "tcpp_sava",
    tcpp_turn => "tcpp_turn",
    tcpp_unified => "tcpp_unified",
    tcpp_vocab => "tcpp_vocab",
    tinyasr => "tinyasr",
    voca => "voca",
    voxtream => "voxtream",
    zonos_mini => "zonos_mini",
    zonos_small => "zonos_small",
}

#[cfg(speech_profile = "tinyasr")]
pub(crate) use tinyasr::choice_live;

#[cfg(test)]
mod tests;

pub(crate) mod synthesis;
#[cfg(speech_profile = "drama_nv")]
pub(crate) use drama_nv::{MODEL as DRAMA_NV, REASON as DRAMA_NV_REASON};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub(crate) enum Parameter {
    Flag(bool),
    Integer(u64),
    Signed(i64),
    Decimal(f64),
    Choice(Choice),
    #[serde(skip_deserializing)]
    Text(PromptText),
    #[cfg(speech_profile = "tcpp_vocab")]
    #[serde(skip_deserializing)]
    Vocabulary(Vec<PromptText>),
}

#[derive(Clone, Serialize, PartialEq)]
pub(crate) struct PromptText(String);

impl std::fmt::Debug for PromptText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Choice { Cpu, Same, Embedding, Reference, V2Vc, Default, Manthos, Chocola, Fraise, Rmvpe, Auto, Vad,
    VeryHigh, Low, VeryLow, UltraLow, AsrLa0, AsrLa3, AsrLa6, AsrLa13,
}

type Fields = BTreeMap<String, Parameter>;

fn request_fields<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Fields, D::Error> {
    parse_request(d, true)
}

fn parse_request<'de, D: serde::Deserializer<'de>>(d: D, allow_prompt: bool) -> Result<Fields, D::Error> {
    // Prompt text belongs to a request, never to a package or session.
    let mut fields = Fields::new();
    for (key, raw) in BTreeMap::<String, Value>::deserialize(d)? {
        let value = match raw {
            #[cfg(speech_profile = "tcpp_vocab")]
            Value::Array(terms) if allow_prompt && key == "vocabulary" => {
                let terms = tcpp_vocab::vocabulary(&json!({"vocabulary":terms}))
                    .map_err(<D::Error as serde::de::Error>::custom)?;
                Parameter::Vocabulary(terms.into_iter().map(PromptText).collect())
            }
            #[cfg(speech_profile = "neutts")]
            Value::String(text) if neutts::choice(&key, &text) => Parameter::Text(PromptText(text)),
            Value::String(text) if allow_prompt && matches!(key.as_str(), "system_prompt" | "instruct" | "instruction"
                | "reference_text" | "target_language" | "language") && !text.contains('\0') =>
                Parameter::Text(PromptText(text)),
            other => serde_json::from_value(other)
                .map_err(|_| <D::Error as serde::de::Error>::custom("invalid_parameter"))?,
        };
        fields.insert(key, value);
    }
    profile_fields::<D::Error>(fields)
}

fn session_fields<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Fields, D::Error> {
    profile_fields::<D::Error>(Fields::deserialize(d)?)
}

fn profile_fields<E: serde::de::Error>(mut fields: Fields) -> Result<Fields, E> {
    for (key, value) in &mut fields {
        if !matches!(key.as_str(), "semitone_shift" | "frames_after_eos") {
            if let Parameter::Signed(number) = value {
                *value = Parameter::Decimal(*number as f64);
            }
        }
        let valid = match value {
            Parameter::Decimal(_) => matches!(key.as_str(), "duration_sec" | "speaking_rate_bps" | "headroom_db"
                | "intelligibility_guidance_scale" | "similarity_guidance_scale"
                | "unvoiced_protection" | "retrieval_blend" | "audio_chunk_duration_sec"
                | "temperature" | "top_p" | "guidance_scale" | "acoustic_guidance_scale"
                | "mog_guidance_scale" | "speaking_rate" | "audio_chunk_overlap_sec" | "chunk_size_ms" | "speaker_threshold"),
            Parameter::Signed(_) => matches!(key.as_str(), "semitone_shift" | "frames_after_eos"),
            Parameter::Choice(Choice::Default | Choice::Manthos | Choice::Chocola | Choice::Fraise) => key == "voice_id",
            Parameter::Choice(Choice::Rmvpe) => key == "pitch_extractor",
            Parameter::Choice(Choice::Auto | Choice::Vad) => key == "audio_chunk_mode",
            Parameter::Choice(Choice::V2Vc) => key == "route",
            Parameter::Choice(Choice::VeryHigh | Choice::Low | Choice::VeryLow | Choice::UltraLow
                | Choice::AsrLa0 | Choice::AsrLa3 | Choice::AsrLa6 | Choice::AsrLa13) => key == "latency_profile",
            Parameter::Choice(_) => matches!(key.as_str(), "encoder_backend" | "speaker_mode"),
            _ => true,
        };
        if !valid { return Err(serde::de::Error::custom("invalid_parameter")); }
    }
    Ok(fields)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, remote = "Self")]
pub(crate) struct ProfileSelection {
    pub route_id: String,
    #[serde(default, deserialize_with = "session_fields")]
    pub session: Fields,
    #[serde(default, deserialize_with = "request_fields")]
    pub request: Fields,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    #[serde(rename = "targetId", skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
}

impl<'de> Deserialize<'de> for ProfileSelection {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let selection = Self::deserialize(d)?;
        #[cfg(speech_profile = "tcpp_vocab")]
        if selection.request.contains_key("vocabulary") {
            let row = selection.checked(None).map_err(<D::Error as serde::de::Error>::custom)?;
            if !tcpp_vocab::matches(row) {
                return Err(serde::de::Error::custom("unsupported_model"));
            }
        }
        Ok(selection)
    }
}

impl Serialize for ProfileSelection {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, s)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProfileSnapshot {
    selection: ProfileSelection,
    binding: Value,
    actual_device: Value,
}

pub(crate) fn route_id(row: &Value) -> String {
    // A cold and a running instance of the same planned backend share an address.
    let address = json!([row["engine"], row["family"], row["model"], row["task"], row["mode"],
        row["planned_backend"]]);
    let digest = Sha256::digest(address.to_string());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("r1-{hex}")
}

fn registered(row: &Value) -> bool {
    use acpp_server::Backend;
    let known_backend = [Backend::Cpu, Backend::Cuda, Backend::Metal, Backend::Vulkan]
        .into_iter().any(|backend| row["planned_backend"] == super::acpp::backend_key(backend));
    #[cfg(speech_profile = "index_tail")]
    if known_backend && slots::speech_slug(row) == Ok("index_tail") {
        return true;
    }
    known_backend && row["engine"] == "audio.cpp" && crate::components::capabilities::audio_specs().into_iter()
        .any(|(model, family, task, mode)| row["model"] == model && row["family"] == family
            && row["task"] == task && row["mode"] == json!(mode))
}

fn schema(row: &Value) -> Value {
    let mut supported = registered(row) || rvc::matches(row) || slots::package(row).is_some();
    #[cfg(speech_profile = "tcpp_unified")]
    { supported |= tcpp_unified::streaming(row); }
    #[cfg(speech_profile = "tcpp_vocab")]
    { supported |= tcpp_vocab::matches(row); }
    #[cfg(speech_profile = "deformer")]
    { supported |= deformer::matches(row); }
    #[cfg(speech_profile = "zonos_small")]
    { supported |= zonos_small::matches(row); }
    #[cfg(speech_profile = "sidon")]
    { supported |= row["family"] == "dialogue_sidon2" && sidon_route(&route_id(row)).is_ok(); }
    #[cfg(speech_profile = "neutts")]
    { supported |= slots::speech_slug(row) == Ok("neutts"); }
    #[cfg(speech_profile = "fish_thinker")]
    { supported |= fish_thinker::matches(row); }
    #[cfg(speech_profile = "meanvc2")]
    { supported |= meanvc2::matches(row); }
    #[cfg(speech_profile = "delta_drama")]
    { supported |= slots::speech_slug(row) == Ok("delta_drama"); }
    #[cfg(speech_profile = "seed_vc")]
    { supported |= seed_vc::matches(row); }
    #[cfg(speech_profile = "zonos_mini")]
    { supported |= slots::speech_slug(row) == Ok("zonos_mini"); }
    if row["running"] != true || row["usable"] != true || !supported
        || row["backend"] != row["planned_backend"] || row["backend"].is_null()
        || !row["reason"].is_null() || row.get("schema").is_some_and(|s| s != 1)
    {
        return json!({"session":{}, "request":{}});
    }
    parameter_rules(row, |scope, key| row[scope].as_array().is_some_and(|a| a.iter().any(|v| v == key)))
}

fn parameter_rules(row: &Value, has: impl Fn(&str, &str) -> bool) -> Value {
    #[cfg(speech_profile = "tcpp_unified")]
    if tcpp_unified::streaming(row) { return tcpp_unified::rules(); }
    #[cfg(speech_profile = "delta_nemo_diar")]
    if let Some(schema) = delta_nemo_diar::rules(row, &has) { return schema; }
    #[cfg(speech_profile = "tcpp_vocab")]
    if tcpp_vocab::matches(row) && has("request_params", "hotwords") {
        return json!({"session":{}, "request":{"vocabulary":{"type":"array","items":{"type":"string"}}}});
    }
    #[cfg(speech_profile = "confucius")]
    if confucius::matches(row) {
        return confucius::rules(row, has);
    }
    #[cfg(speech_profile = "deformer")]
    if deformer::matches(row) && has("request_params", "audio_chunk_overlap_sec") {
        return deformer::rules();
    }
    #[cfg(speech_profile = "zonos_small")]
    if zonos_small::matches(row) { return zonos_small::rules(row, has); }
    #[cfg(speech_profile = "sidon")]
    if row["family"] == "dialogue_sidon2" && row["task"] == "sep" && row["mode"] == "offline"
        && has("request_params", "audio_chunk_duration_sec") && has("request_params", "audio_chunk_overlap_sec")
    {
        return sidon::rules();
    }
    #[cfg(speech_profile = "neutts")]
    if slots::speech_slug(row) == Ok("neutts") {
        return neutts::rules(has);
    }
    #[cfg(speech_profile = "fish_thinker")]
    if fish_thinker::matches(row) {
        return fish_thinker::rules(has);
    }
    #[cfg(speech_profile = "meanvc2")]
    if meanvc2::matches(row) && has("request_params", "seed") {
        return json!({"session":{}, "request":{"seed":{"type":"integer","minimum":0,"maximum":meanvc2::MAX_SEED}}});
    }
    if rvc::matches(row) { return rvc::rules(has); }
    #[cfg(speech_profile = "delta_drama")]
    if slots::speech_slug(row) == Ok("delta_drama") {
        return delta_drama::rules(has);
    }
    #[cfg(speech_profile = "seed_vc")]
    if seed_vc::matches(row) {
        return seed_vc::rules(has);
    }
    #[cfg(speech_profile = "zonos_mini")]
    if row["model"] == zonos_mini::MODEL {
        return zonos_mini::rules(has);
    }
    let mut schema = json!({"session":{}, "request":{}});
    #[cfg(speech_profile = "index_tail")]
    if slots::speech_slug(row) == Ok("index_tail") && has("request_params", index_tail::TRIM) {
        schema["request"][index_tail::TRIM] = json!({"type":"boolean"});
    }
    let streaming = row["mode"] == json!(acpp_server::Mode::Streaming);
    if row["family"] == "audio8_tts" && row["model"] == super::acpp::AUDIO8 && row["task"] == "tts" && streaming {
        if has("session_params", "incremental_streaming") {
            schema["session"]["incremental_streaming"] = json!({"type":"boolean"});
        }
        if has("request_params", "stream_chunk_frames") {
            schema["request"]["stream_chunk_frames"] = json!({"type":"integer","enum":[8]});
        }
        if has("request_params", "seed") {
            schema["request"]["seed"] = json!({"type":"integer","minimum":0,"maximum":u64::MAX});
        }
    }
    if row["family"] == "gigaam_asr" && row["task"] == "asr" {
        let verified = row["running"] != true || row["packages"].as_array().is_some_and(|packages|
            packages.iter().any(|p| p["selected"] == true && p["installed"] == true && p["generation"] == row["generation"]));
        let vad = has("session_params", "gigaam_asr.vad_model_path")
            && (row["silero_generation"].is_string() || row["running"] != true);
        if streaming && has("session_params", "gigaam_asr.future_context_ms") {
            schema["session"]["gigaam_asr.future_context_ms"] =
                json!({"type":"integer","enum":if verified { vec![160,320,640] } else { vec![320] }});
        }
        if verified && streaming && vad && has("request_params", "endpoint_silence_ms") {
            schema["request"]["endpoint_silence_ms"] = json!({"type":"integer","minimum":0,"maximum":10000});
        }
        if verified && !streaming && has("request_params", "audio_chunk_mode") {
            schema["request"]["audio_chunk_mode"] =
                json!({"type":"string","enum":if vad { vec!["auto","vad"] } else { vec!["auto"] }});
        }
        if verified && !streaming && has("request_params", "audio_chunk_duration_sec") {
            schema["request"]["audio_chunk_duration_sec"] = json!({"type":"number","minimum":0.02,"maximum":25});
        }
        if !streaming && has("request_params", "return_timestamps") {
            schema["request"]["return_timestamps"] = json!({"type":"boolean"});
        }
    }
    schema
}

impl ProfileSelection {
    // A saved project must remain readable offline. Only resolve() can admit a live instance.
    pub(crate) fn checked(&self, engine: Option<&str>) -> Result<&'static Value, &'static str> {
        use acpp_server::Backend;
        use crate::components::capabilities;
        static ROUTES: std::sync::LazyLock<BTreeMap<String, Value>> = std::sync::LazyLock::new(|| {
            let mut routes = BTreeMap::new();
            for (model, family, task, mode) in capabilities::audio_specs() {
                let recognition = matches!(task, "asr" | "diar") && mode == acpp_server::Mode::Offline;
                if !(recognition || matches!(task, "tts" | "clon")) || model == super::qwen_tts::ENGINE_STRESS {
                    continue;
                }
                for backend in [Backend::Cpu, Backend::Cuda, Backend::Metal, Backend::Vulkan] {
                    let mut row = capabilities::route("audio.cpp", family, model, task, mode, false);
                    row["planned_backend"] = super::acpp::backend_key(backend).into();
                    row["profile_params"] = parameter_rules(&row, |_, _| true);
                    routes.insert(route_id(&row), row);
                }
            }
            #[cfg(speech_profile = "index_tail")]
            for backend in [Backend::Cpu, Backend::Cuda, Backend::Metal, Backend::Vulkan] {
                let mut row = index_tail::route();
                row["planned_backend"] = super::acpp::backend_key(backend).into();
                row["profile_params"] = parameter_rules(&row, |_, _| true);
                routes.insert(route_id(&row), row);
            }
            #[cfg(speech_profile = "drama_nv")]
            {
                let row = drama_nv::candidate();
                routes.insert(route_id(&row), row);
            }
            #[cfg(speech_profile = "delta_drama")]
            for backend in [None, Some(Backend::Cpu), Some(Backend::Cuda), Some(Backend::Vulkan), Some(Backend::Metal)] {
                let mut row = delta_drama::candidate();
                row["planned_backend"] = json!(backend.map(super::acpp::backend_key));
                routes.insert(route_id(&row), row);
            }
            #[cfg(speech_profile = "zonos_small")]
            for backend in [Backend::Cpu, Backend::Cuda] {
                for row in zonos_small::addresses(super::acpp::backend_key(backend)) {
                    routes.insert(route_id(&row), row);
                }
            }
            for route in slots::listening_routes() {
                let row = capabilities::route(route.engine, route.family, route.model, route.task,
                    route.mode, false);
                if let Some((_, slots::Unit::Unavailable)) = slots::listening(&row) {
                    routes.insert(route_id(&row), row);
                    continue;
                }
                for backend in [Backend::Cpu, Backend::Cuda, Backend::Metal, Backend::Vulkan] {
                    let mut row = row.clone();
                    row["planned_backend"] = super::acpp::backend_key(backend).into();
                    row["profile_params"] = parameter_rules(&row, |_, _| true);
                    routes.insert(route_id(&row), row);
                }
            }
            #[cfg(speech_profile = "zonos_mini")]
            for backend in [Backend::Cpu, Backend::Metal] {
                let row = zonos_mini::address(super::acpp::backend_key(backend));
                routes.insert(route_id(&row), row);
            }
            #[cfg(speech_profile = "voxtream")]
            {
                let row = voxtream::candidate();
                routes.insert(route_id(&row), row);
            }
            #[cfg(speech_profile = "pocket")]
            {
                let row = pocket::candidate();
                routes.insert(route_id(&row), row);
            }
            #[cfg(speech_profile = "gradium")]
            for row in gradium::candidates() {
                routes.insert(route_id(&row), row);
            }
            #[cfg(speech_profile = "neutts")]
            for mode in [acpp_server::Mode::Offline, acpp_server::Mode::Streaming] {
                let row = neutts::candidate(mode);
                routes.insert(route_id(&row), row);
            }
            routes
        });
        let row = ROUTES.get(&self.route_id).ok_or("route_missing")?;
        if engine.is_some_and(|id| row["model"] != id) {
            return Err("route_changed");
        }
        if let Some((_, slots::Unit::Unavailable)) = slots::listening(row) {
            #[cfg(speech_profile = "confucius")]
            if confucius::matches(row) { confucius::validate(self, row)?; }
            return Err("missing_release");
        }
        if self.resource.is_some() {
            return Err("resource_unverified");
        }
        if let Some(id) = &self.target_id {
            let digest = id.strip_prefix("t1-").ok_or("target_missing")?;
            if digest.len() != 64 || !digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return Err("target_missing");
            }
        }
        if row["family"] == "gigaam_asr" && self.request.contains_key("batch") {
            return Err("missing_contract");
        }
        #[cfg(speech_profile = "gradium")]
        if slots::speech_slug(row) == Ok("gradium") {
            gradium::validate(self)?;
            return Ok(row);
        }
        self.check_fields(&row["profile_params"])?;
        #[cfg(speech_profile = "voxtream")]
        if slots::speech_slug(row) == Ok("voxtream") { return Err("missing_release"); }
        #[cfg(speech_profile = "zonos_small")]
        if zonos_small::matches(row) { zonos_small::combination(self, row)?; }
        #[cfg(speech_profile = "zonos_mini")]
        if row["model"] == zonos_mini::MODEL { zonos_mini::combination(self)?; }
        Ok(row)
    }

    fn check_fields(&self, rules: &Value) -> Result<(), &'static str> {
        validate(&self.session, &rules["session"], "unknown_session_parameter")?;
        validate(&self.request, &rules["request"], "unknown_request_parameter")
    }

    pub(crate) fn model_key(&self, engine: &str) -> Result<String, &'static str> {
        let row = self.checked(Some(engine))?;
        let identity = json!({
            "route_id": self.route_id, "engine": row["engine"], "model": engine,
            "family": row["family"], "mode": row["mode"], "task": row["task"],
            "backend": row["planned_backend"], "targetId": self.target_id,
            "session": self.session, "release_id": row["release_id"], "protocol": row["protocol"],
            "abi": row["abi"], "generation": row["generation"], "files": row["files"],
            "identity_reason": "unconfirmed"
        });
        Ok(blake3::hash(identity.to_string().as_bytes()).to_hex().to_string())
    }
}

fn validate(fields: &Fields, rules: &Value, unknown: &'static str) -> Result<(), &'static str> {
    for (key, value) in fields {
        let rule = rules.get(key).ok_or(unknown)?;
        let valid = match value {
            #[cfg(speech_profile = "tcpp_vocab")]
            Parameter::Vocabulary(_) => key == "vocabulary" && rule["type"] == "array",
            #[cfg(speech_profile = "neutts")]
            Parameter::Text(PromptText(text)) if rule.get("enum").is_some() && neutts::choice(key, text) =>
                rule["enum"].as_array().is_some_and(|items| items.contains(&json!(text))),
            Parameter::Text(PromptText(text)) => matches!(key.as_str(), "system_prompt" | "instruct"
                | "instruction" | "reference_text" | "target_language" | "language")
                && rule["type"] == "string" && rule.get("enum").is_none() && !text.contains('\0'),
            Parameter::Choice(_) => rule["enum"].as_array().is_some_and(|items| items.contains(&json!(value))),
            Parameter::Decimal(_) | Parameter::Integer(_) if rule["type"] == "number" => {
                json!(value).as_f64().is_some_and(|n| n.is_finite()
                    && rule["minimum"].as_f64().is_none_or(|min| n >= min)
                    && rule["exclusiveMinimum"].as_f64().is_none_or(|min| n > min)
                    && rule["maximum"].as_f64().is_none_or(|max| n <= max))
            }
            Parameter::Signed(_) | Parameter::Integer(_) if key == "semitone_shift" => {
                rule["type"] == "integer" && json!(value).as_i64().is_some_and(|n|
                    rule["minimum"].as_i64().is_some_and(|min| n >= min)
                    && rule["maximum"].as_i64().is_some_and(|max| n <= max))
            }
            Parameter::Signed(_) | Parameter::Decimal(_) => false,
            Parameter::Flag(_) => rule["type"] == "boolean",
            Parameter::Integer(n) => rule["type"] == "integer" && match rule["enum"].as_array() {
                Some(values) => values.iter().any(|v| v.as_u64() == Some(*n)),
                None => rule["minimum"].as_u64().is_some_and(|min| *n >= min)
                    && (key == "top_k" && rule.get("maximum").is_none()
                        || rule["maximum"].as_u64().is_some_and(|max| *n <= max)),
            },
        };
        if !valid {
            return Err("invalid_parameter");
        }
    }
    Ok(())
}

/// Only server-owned routes are evidence. A previous snapshot requires a fresh live probe.
/// Validate the proposed binding privately. Normal discovery and execution
/// must keep rejecting an installed unit with no route bound to it yet.
pub(crate) fn resolve_activation<'a>(
    routes: &'a [Value], selection: &ProfileSelection,
) -> Result<ProfileSnapshot, &'a str> {
    let mut rows = routes.iter().filter(|r| r["route_id"] == selection.route_id);
    let row = rows.next().ok_or("route_missing")?;
    if rows.next().is_some() { return Err("ambiguous_route"); }
    #[cfg(speech_profile = "index_tail")]
    let index = slots::speech_slug(row) == Ok("index_tail");
    #[cfg(not(speech_profile = "index_tail"))]
    let index = false;
    if (row["analysisProfile"] != true && !index) || row["canActivate"] != true || row["usable"] != true
        || row["running"] != true || row["runningReleaseId"] != row["release_id"]
        || row["runningTargetId"] != row["plannedTargetId"] || (!index && analysis::registered_id(row).is_none()) {
        return resolve(routes, selection, None);
    }
    let packages = row["packages"].as_array().ok_or("packages_absent")?;
    if packages.iter().any(|p| p["selected"] == true) {
        return resolve(routes, selection, None);
    }
    let mut candidates = packages.iter().enumerate().filter(|(_, p)| p["unitSelected"] == true);
    let (index, candidate) = candidates.next().ok_or("package_not_selected")?;
    if candidates.next().is_some() || candidate["selected"] != false || candidate["installed"] != true
        || candidate["restartRequired"] != false || candidate["targetId"] != row["plannedTargetId"]
        || ["generation", "route_id", "revision", "release_id", "protocol", "abi", "files"]
            .iter().any(|&field| row[field].is_null() || candidate[field] != row[field]) {
        return Err("generation_changed");
    }
    // Run the same registration, file, parameter and device checks as a job.
    // This copy is never published or passed to commit_profile.
    let mut proposal = row.clone();
    proposal["packages"][index]["selected"] = true.into();
    resolve(&[proposal], selection, None).map_err(|code| match code {
        "missing_contract" => "missing_contract",
        "invalid_parameter" => "invalid_parameter",
        "target_conflict" => "target_conflict",
        "unknown_request_parameter" => "unknown_request_parameter",
        "unknown_session_parameter" => "unknown_session_parameter",
        "package_conflict" => "package_conflict",
        "device_changed" => "device_changed",
        "unsupported_abi" => "unsupported_abi",
        _ => "route_unavailable",
    })
}

pub(crate) fn resolve<'a>(
    routes: &'a [Value], selection: &ProfileSelection, previous: Option<&ProfileSnapshot>,
) -> Result<ProfileSnapshot, &'a str> {
    if let Some(result) = slots::resolve_extension(routes, selection, previous) {
        return result;
    }
    resolve_with(routes, selection, previous, registered)
}

// Pack availability is verified independently from a resident server. A first
// request still acquires the configured audio.cpp program and device.
fn acpp_on_demand(row: &Value) -> bool {
    row["acppOnDemand"] == true && row["running"] == false
        && row["engine"] == "tinyasr" && row["family"] == "tinyasr"
        && row["task"] == "asr" && crate::app::component_sessions::tinyasr::PACKS.iter().any(|p| row["model"] == p.0)
        && row["protocol"] == "tinyasr" && row["abi"] == "gguf" && row["variant"] == "q4_0"
        && matches!(row["planned_backend"].as_str(), Some("cpu" | "cuda" | "metal" | "vulkan"))
}

fn resolve_with<'a>(
    routes: &'a [Value], selection: &ProfileSelection, previous: Option<&ProfileSnapshot>,
    accepts: impl FnOnce(&Value) -> bool,
) -> Result<ProfileSnapshot, &'a str> {
    let mut matches = routes.iter().filter(|r| r["route_id"] == selection.route_id);
    let row = matches.next().ok_or("route_missing")?;
    if matches.next().is_some() {
        return Err("ambiguous_route");
    }
    if row.get("schema").is_some_and(|v| v != 1) {
        return Err("unknown_schema");
    }
    if route_id(row) != selection.route_id {
        return Err("route_changed");
    }
    #[cfg(speech_profile = "pocket")]
    if pocket::matches(row) {
        return Err(pocket::reason(row));
    }
    if row["installed"] != true || row["available"] != true {
        return Err(row["reason"].as_str().unwrap_or("unavailable"));
    }
    let cold = row["reason"] == "not_running" && previous.is_none()
        && row["running"] == false && row["usable"] == false;
    if !cold && !row["reason"].is_null() {
        return Err(row["reason"].as_str().unwrap_or("unknown_schema"));
    }
    if !accepts(row) {
        return Err("unsupported_mode");
    }
    if (!row["backend"].is_null() && row["backend"] != row["planned_backend"])
        || (row["running"] == true && row["backend"].is_null())
    {
        return Err("backend_conflict");
    }
    if row["planned_backend"].as_str().is_none_or(|s| s.trim().is_empty())
        || (!cold && ((row["running"] != true && !acpp_on_demand(row)) || row["usable"] != true))
    {
        return Err("probe_required");
    }
    if selection.resource.is_some() {
        return Err("resource_unverified");
    }
    let target = match (&selection.target_id, row.get("targets")) {
        (None, None) => Value::Null,
        (Some(id), Some(Value::Array(targets))) if !id.is_empty() => {
            let mut found = targets.iter().filter(|t| t["targetId"] == *id);
            let target = found.next().ok_or("target_missing")?;
            if found.next().is_some() || target["backend"] != row["planned_backend"] {
                return Err("target_conflict");
            }
            if !target["reason"].is_null() || target["state"] != "ready" {
                return Err(target["reason"].as_str().unwrap_or("target_unavailable"));
            }
            let planned = &row["plannedTargetId"];
            let physical_target = if target["kind"] == "auto" {
                let physical = planned.as_str().ok_or("target_missing")?;
                let mut cards = targets.iter().filter(|t| t["targetId"] == physical);
                let card = cards.next().ok_or("target_missing")?;
                if cards.next().is_some() || card["kind"] == "auto" || card["backend"] != target["backend"]
                    || card["state"] != "ready" || !card["reason"].is_null()
                {
                    return Err("target_conflict");
                }
                card
            } else {
                if !planned.is_null() && planned.as_str() != Some(id.as_str()) {
                    return Err("target_conflict");
                }
                target
            };
            if !row["runningTargetId"].is_null() && row["runningTargetId"] != physical_target["targetId"] {
                return Err("target_conflict");
            }
            json!([id, target["kind"], target["capability"], planned,
                physical_target["kind"], physical_target["capability"], physical_target["build"],
                row["requestedTargetId"], row["revision"]])
        }
        _ => return Err(row["targetReason"].as_str().unwrap_or("target_missing")),
    };
    let mut binding = json!([row["release_id"], row["protocol"], row["abi"], row["generation"],
        row["files"], row["requested_backend"], row["requested_device"], target]);
    if row["family"] == "tinyasr" {
        binding.as_array_mut().unwrap().push(json!({"model":row["model"], "backend":row["planned_backend"]}));
    }
    if row["family"] == "gigaam_asr" {
        if selection.request.contains_key("batch") { return Err("missing_contract"); }
        let needs_vad = matches!(selection.request.get("audio_chunk_mode"), Some(Parameter::Choice(Choice::Vad)))
            || matches!(selection.request.get("endpoint_silence_ms"), Some(Parameter::Integer(1..)));
        binding.as_array_mut().unwrap().push(json!({
            "model":row["model"], "backend":row["planned_backend"],
            "silero":needs_vad.then_some(&row["silero_generation"])
        }));
    }
    if let Some(old) = previous {
        if old.selection != *selection || old.binding != binding
            || (!old.actual_device.is_null() && old.actual_device != row["actual_device"])
        {
            return Err("generation_changed");
        }
    }
    let rules = schema(row);
    selection.check_fields(&rules)?;
    #[cfg(speech_profile = "zonos_small")]
    if zonos_small::matches(row) { zonos_small::combination(selection, row)?; }
    #[cfg(speech_profile = "sidon")]
    if row["family"] == "dialogue_sidon2" {
        sidon::options(selection)?;
    }
    #[cfg(speech_profile = "zonos_mini")]
    if row["model"] == zonos_mini::MODEL {
        selection.checked(Some(zonos_mini::MODEL))?;
        if zonos_mini::required_unit(selection) != zonos_mini::MODEL {
            return Err("missing_release");
        }
    }
    Ok(ProfileSnapshot { selection: selection.clone(), binding, actual_device: row["actual_device"].clone() })
}

// Only a full inventory can add candidates. Fixed slices describe existing probes in place.
pub(crate) trait RouteInventory: AsMut<[Value]> {
    fn add_candidates(&mut self) {}
}

impl RouteInventory for [Value] {}
impl<const N: usize> RouteInventory for [Value; N] {}
impl RouteInventory for Vec<Value> {
    fn add_candidates(&mut self) {
        #[cfg(speech_profile = "zonos_small")]
        zonos_small::add_candidates(self);
        #[cfg(speech_profile = "gradium")]
        if self.iter().any(|row| row["engine"] == "audio.cpp" && row["task"] == "tts") {
            for candidate in gradium::candidates() {
                if !self.iter().any(|row| row["model"] == candidate["model"]
                    && route_id(row) == candidate["route_id"]) {
                    self.push(candidate);
                }
            }
        }
        #[cfg(speech_profile = "neutts")]
        if self.iter().any(|row| row["engine"] == "audio.cpp" && row["task"] == "tts") {
            for mode in [acpp_server::Mode::Offline, acpp_server::Mode::Streaming] {
                if !self.iter().any(|row| row["model"] == neutts::MODEL && row["mode"] == json!(mode)) {
                    self.push(neutts::candidate(mode));
                }
            }
        }
        #[cfg(speech_profile = "reuse")]
        if self.iter().any(|row| row["engine"] == "audio.cpp") {
            reuse::add_candidate(self);
        }
        if self.iter().any(|row| row["engine"] == "audio.cpp") && !self.iter().any(rvc::matches) {
            self.push(rvc::candidate());
        }
        #[cfg(speech_profile = "crisper")]
        if self.iter().any(|row| row["engine"] == "audio.cpp" && row["model"] == super::acpp::CRISPERWHISPER) {
            slots::add_unavailable_listening(self);
        }
        #[cfg(any(speech_profile = "delta_drama", speech_profile = "drama_nv"))]
        if crate::components::capabilities::audio_specs().into_iter().any(|(model, family, task, mode)|
            task == "tts" && mode == acpp_server::Mode::Offline && self.iter().any(|row|
                row["engine"] == "audio.cpp" && row["task"] == task && row["mode"] == json!(mode)
                    && row["model"] == model && row["family"] == family))
        {
            #[cfg(speech_profile = "delta_drama")]
            if !self.iter().any(|row| slots::speech_slug(row) == Ok("delta_drama")) {
                self.push(delta_drama::candidate());
            }
            #[cfg(speech_profile = "drama_nv")]
            if !self.iter().any(|row| row["model"] == DRAMA_NV) {
                self.push(drama_nv::candidate());
            }
        }
        #[cfg(speech_profile = "voxtream")]
        if self.iter().any(|row| row["engine"] == "audio.cpp" && row["task"] == "tts")
            && !self.iter().any(|row| slots::speech_slug(row) == Ok("voxtream"))
        {
            self.push(voxtream::candidate());
        }
        #[cfg(speech_profile = "pocket")]
        if self.iter().any(|row| row["engine"] == "audio.cpp" && row["task"] == "tts")
            && !self.iter().any(pocket::matches)
        {
            self.push(pocket::candidate());
        }
    }
}

pub(crate) fn describe(routes: &mut (impl RouteInventory + ?Sized)) {
    routes.add_candidates();
    let routes = routes.as_mut();
    for row in routes.iter_mut() {
        if row["planned_backend"].is_null() && !row["backend"].is_null() {
            row["planned_backend"] = row["backend"].clone();
        }
        row["route_id"] = route_id(row).into();
        row["profile_params"] = schema(row);
        row["identity_reason"] = json!(["release_id", "protocol", "abi", "generation", "files"]
            .iter().any(|key| row[*key].is_null()).then_some("identity_unknown"));
    }
    for index in 0..routes.len() {
        let row = &routes[index];
        let selection = ProfileSelection {
            route_id: route_id(row), session: Fields::new(), request: Fields::new(),
            resource: None, target_id: row["requestedTargetId"].as_str()
                .or_else(|| row["plannedTargetId"].as_str()).map(str::to_owned),
        };
        let result = resolve(routes, &selection, None);
        let reason = json!(result.err());
        routes[index]["selectable"] = reason.is_null().into();
        routes[index]["selection_reason"] = reason;
    }
    slots::describe(routes);
    for row in routes {
        #[cfg(speech_profile = "index_tail")]
        if slots::speech_slug(row) == Ok("index_tail") {
            // Registration identity is visible even while a cold route is not yet selectable.
            row["profile_slug"] = "index_tail".into();
            row["profile_stage"] = "tts".into();
        }
        #[cfg(speech_profile = "neutts")]
        if slots::speech_slug(row) == Ok("neutts") && row["selection_reason"] == "missing_release" {
            row["profile_slug"] = "neutts".into();
            row["profile_stage"] = "tts".into();
            row["profile_params"] = neutts::rules(|_, _| true);
        }
        if row["family"] == "gigaam_asr" && row["selection_reason"] == "package_not_selected"
            && row["packages"].as_array().is_some_and(|pkgs| pkgs.iter().any(|p| p["unitSelected"] == true))
        {
            row["selectable"] = true.into();
            row["selection_reason"] = Value::Null;
            row["profile_params"] = json!({"session":{}, "request":{}});
            row["live_reason"] = json!("package_not_selected");
            row["live_stage"] = Value::Null;
            continue;
        }
        #[cfg(speech_profile = "drama_nv")]
        if slots::speech_slug(row) == Ok("drama_nv") && row["selection_reason"] == DRAMA_NV_REASON {
            row["profile_slug"] = "drama_nv".into();
            row["profile_stage"] = "tts".into();
            row["runningReleaseId"] = Value::Null;
            row["runningReason"] = DRAMA_NV_REASON.into();
        }
        #[cfg(speech_profile = "delta_drama")]
        if slots::speech_slug(row) == Ok("delta_drama") && row["selection_reason"] == "missing_release" {
            row["profile_slug"] = "delta_drama".into();
            row["profile_stage"] = "tts".into();
            row["profile_params"] = delta_drama::rules(|_, _| true);
        }
        let stage = match row["task"].as_str() {
            #[cfg(speech_profile = "meanvc2")]
            Some("vc") if meanvc2::matches(row) && row["mode"] == "streaming" => "conversion",
            Some("live") => "cleanup",
            Some("turn") => "turn",
            Some("asr") if row["mode"] == "streaming" => "asr",
            _ => continue,
        };
        let reason = if (stage == "conversion" || row["profile_slug"] == "confucius")
            && row["selection_reason"] == "missing_release" {
            Some("missing_release")
        } else if row["profile_stage"] != "live" && LiveProfile::builtin(row).is_none() {
            Some("missing_contract")
        } else if row["selectable"] != true {
            Some("unavailable")
        } else { None };
        row["live_stage"] = json!(reason.is_none().then_some(stage));
        row["live_reason"] = json!(reason);
    }
}
