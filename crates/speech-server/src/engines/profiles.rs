use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub(crate) enum Parameter {
    Flag(bool),
    Integer(u64),
}

type Fields = BTreeMap<String, Parameter>;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProfileSelection {
    pub route_id: String,
    #[serde(default)]
    pub session: Fields,
    #[serde(default)]
    pub request: Fields,
    pub resource: Option<String>,
    #[serde(rename = "targetId")]
    pub target_id: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct ProfileSnapshot {
    selection: ProfileSelection,
    binding: Value,
    actual_device: Value,
}

fn route_id(row: &Value) -> String {
    // A cold and a running instance of the same planned backend share an address.
    let address = json!([row["engine"], row["family"], row["model"], row["task"], row["mode"],
        row["planned_backend"]]);
    let digest = Sha256::digest(address.to_string());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("r1-{hex}")
}

fn schema(row: &Value) -> Value {
    let mut schema = json!({"session":{}, "request":{}});
    if row["engine"] != "audio.cpp" || row["running"] != true || row["usable"] != true {
        return schema;
    }
    let has = |scope: &str, key: &str| row[scope].as_array().is_some_and(|a| a.iter().any(|v| v == key));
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
        if streaming && has("session_params", "gigaam_asr.future_context_ms") {
            schema["session"]["gigaam_asr.future_context_ms"] =
                json!({"type":"integer","enum":[speech_engines::acpp::LIVE_FUTURE_MS]});
        }
        if !streaming && has("request_params", "return_timestamps") {
            schema["request"]["return_timestamps"] = json!({"type":"boolean"});
        }
    }
    schema
}

fn validate(fields: &Fields, rules: &Value, unknown: &'static str) -> Result<(), &'static str> {
    for (key, value) in fields {
        let rule = rules.get(key).ok_or(unknown)?;
        let valid = match value {
            Parameter::Flag(_) => rule["type"] == "boolean",
            Parameter::Integer(n) => rule["type"] == "integer" && match rule["enum"].as_array() {
                Some(values) => values.iter().any(|v| v.as_u64() == Some(*n)),
                None => rule["minimum"].as_u64().is_some_and(|min| *n >= min)
                    && rule["maximum"].as_u64().is_some_and(|max| *n <= max),
            },
        };
        if !valid {
            return Err("invalid_parameter");
        }
    }
    Ok(())
}

/// Only server-owned routes are evidence. A previous snapshot requires a fresh live probe.
pub(crate) fn resolve<'a>(
    routes: &'a [Value], selection: &ProfileSelection, previous: Option<&ProfileSnapshot>,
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
    if row["installed"] != true || row["available"] != true {
        return Err(row["reason"].as_str().unwrap_or("unavailable"));
    }
    if let Some(reason) = row["reason"].as_str() {
        if reason != "not_running" || previous.is_some() {
            return Err(reason);
        }
    }
    if row["running"] == true && (row["backend"].is_null() || row["backend"] != row["planned_backend"]) {
        return Err("backend_conflict");
    }
    if row["planned_backend"].as_str().is_none()
        || ((previous.is_some() || row["reason"] != "not_running") && (row["running"] != true || row["usable"] != true))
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
            json!([id, target["kind"], target["capability"]])
        }
        _ => return Err("target_missing"),
    };
    let binding = json!([row["release_id"], row["protocol"], row["abi"], row["generation"],
        row["files"], row["requested_backend"], row["requested_device"], target]);
    if let Some(old) = previous {
        if old.selection != *selection || old.binding != binding
            || (!old.actual_device.is_null() && old.actual_device != row["actual_device"])
        {
            return Err("generation_changed");
        }
    }
    let rules = schema(row);
    validate(&selection.session, &rules["session"], "unknown_session_parameter")?;
    validate(&selection.request, &rules["request"], "unknown_request_parameter")?;
    Ok(ProfileSnapshot { selection: selection.clone(), binding, actual_device: row["actual_device"].clone() })
}

pub(crate) fn describe(routes: &mut [Value]) {
    for row in routes.iter_mut() {
        if row["planned_backend"].is_null() && !row["backend"].is_null() {
            row["planned_backend"] = row["backend"].clone();
        }
        row["route_id"] = route_id(row).into();
        row["profile_params"] = schema(row);
        row["identity_reason"] = json!(["release_id", "protocol", "abi", "generation"]
            .iter().any(|key| row[*key].is_null()).then_some("identity_unknown"));
    }
    for index in 0..routes.len() {
        let selection = ProfileSelection {
            route_id: route_id(&routes[index]), session: Fields::new(), request: Fields::new(),
            resource: None, target_id: None,
        };
        let result = resolve(routes, &selection, None);
        let reason = json!(result.err());
        routes[index]["selectable"] = reason.is_null().into();
        routes[index]["selection_reason"] = reason;
    }
}
