use super::*;
use std::collections::HashSet;

const REVIEW: &str = "project_director_review";
const PREVIEWS: &str = "project_director_previews";
const FILE: &str = "project_director_preview_file";
const PRONUNCIATION: &str = "project_director_pronunciation";
const CANDIDATE: &str = "project_director_candidate";
const COMPARE: &str = "project_director_compare";
const DECISION: &str = "project_director_compare_decision";

pub(super) fn annotations(name: &str) -> Option<Value> {
    let read = match name {
        REVIEW | PREVIEWS | FILE | PRONUNCIATION | COMPARE => true,
        CANDIDATE | DECISION => false,
        _ => return None,
    };
    Some(json!({
        "title": name.replace('_', " "),
        "readOnlyHint": read, "idempotentHint": read,
        "destructiveHint": name == DECISION, "openWorldHint": name == CANDIDATE
    }))
}

fn component(args: &Value, field: &str) -> Result<String, String> {
    let value = text(args, field)?;
    if matches!(value.as_str(), "." | "..") || value.contains(['/', '\\', ':']) {
        return Err(format!("'{field}' must be a single identifier, not a path or URL"));
    }
    Ok(value)
}

fn director_path(args: &Value, action: &str) -> Result<String, String> {
    component(args, "pid")?;
    project_path(args, &format!("/director/{action}"))
}

fn unique_ids<'a>(args: &'a Value, field: &str) -> Result<&'a Vec<Value>, String> {
    let values = args[field].as_array().filter(|list| !list.is_empty())
        .ok_or_else(|| format!("'{field}' must be a nonempty list"))?;
    let mut seen = HashSet::new();
    for value in values {
        let id = value.as_str().filter(|id| !id.trim().is_empty())
            .ok_or_else(|| format!("'{field}' requires nonempty string IDs"))?;
        if !seen.insert(id) {
            return Err(format!("'{field}' requires unique IDs"));
        }
    }
    Ok(values)
}

fn strict(properties: Value, required: &[&str]) -> Value {
    let mut schema = object(properties, required);
    schema["additionalProperties"] = json!(false);
    schema
}

fn only(args: &Value, fields: &[&str]) -> Result<(), String> {
    let values = args.as_object().ok_or("Expected an object")?;
    if values.keys().any(|key| key != "pid" && !fields.contains(&key.as_str())) {
        return Err("Unexpected director argument".into());
    }
    Ok(())
}

fn block_body(args: &Value) -> Result<Value, String> {
    Ok(json!({"snapshot":text(args, "snapshot")?, "block_id":text(args, "block_id")?}))
}

fn take_number(args: &Value, key: &str) -> Result<Value, String> {
    args[key].as_u64().and_then(|n| u32::try_from(n).ok()).map(Value::from)
        .ok_or_else(|| format!("'{key}' must be an unsigned 32-bit integer"))
}

pub(super) fn tools() -> [Tool; 7] {
    [
        Tool {
            name: REVIEW,
            description: "Review the local montage: blocks, joins, signals and coverage. Use pid alone for the book, chapter or ids (never both) for parts or a truncated report. Missing rates are not zero. Use the audio snapshot for previews, not the save revision or a signal fingerprint. The server defaults threshold_pct to 20.",
            schema: || {
                let mut schema = object(json!({
                    "pid": pid(),
                    "chapter": {"type":"string", "minLength":1},
                    "ids": {"type":"array", "items":{"type":"string","minLength":1}, "minItems":1,
                        "uniqueItems":true, "description":"Block IDs"},
                    "threshold_pct": {"type":"number", "exclusiveMinimum":0}
                }), &["pid"]);
                schema["not"] = json!({"required":["chapter","ids"]});
                schema
            },
            call: |args| {
                let mut body = json!({});
                if args.get("chapter").is_some() {
                    if args.get("ids").is_some() {
                        return Err("Choose either chapter or ids, not both".into());
                    }
                    body["chapter"] = text(args, "chapter")?.into();
                } else if args.get("ids").is_some() {
                    body["ids"] = Value::Array(unique_ids(args, "ids")?.clone());
                }
                if let Some(value) = args.get("threshold_pct") {
                    if !value.as_f64().is_some_and(|n| n.is_finite() && n > 0.0) {
                        return Err("'threshold_pct' must be a positive finite number".into());
                    }
                    body["threshold_pct"] = value.clone();
                }
                post(director_path(args, "review")?, body)
            },
        },
        Tool {
            name: PREVIEWS,
            description: "Prepare temporary local WAVs for 1–16 unique join_ids in review order. Returns snapshot and previews pairing each join_id with a local url or null and reason no_audio. Request further batches separately with the same snapshot. On snapshot_changed review again.",
            schema: || object(json!({
                "pid": pid(),
                "snapshot": {"type":"string","minLength":1},
                "join_ids": {"type":"array", "items":{"type":"string","minLength":1},
                    "minItems":1, "maxItems":16, "uniqueItems":true}
            }), &["pid", "snapshot", "join_ids"]),
            call: |args| {
                let snapshot = text(args, "snapshot")?;
                let joins = unique_ids(args, "join_ids")?;
                if joins.len() > 16 {
                    return Err("Request at most 16 join_ids per batch".into());
                }
                post(director_path(args, "previews")?, json!({"snapshot":snapshot, "join_ids":joins}))
            },
        },
        Tool {
            name: FILE,
            description: "Save one complete preview WAV to agent-files and return {file,mime,bytes}, not a project export. Use only the opaque final token from this project's director preview, pronunciation or blind comparison URL, never a URL or file path.",
            schema: || object(json!({
                "pid": pid(),
                "token": {"type":"string","minLength":1}
            }), &["pid", "token"]),
            call: |args| {
                let token = component(args, "token")?;
                get(director_path(args, &format!("previews/{}", segment(&token)))?)
            },
        },
        Tool {
            name: PRONUNCIATION,
            description: "Read saved QC, status, coverage and the audible clip URL for a take at the review snapshot. No ASR. For listen, offer playback only; never infer a score.",
            schema: || strict(json!({
                "pid":pid(), "snapshot":{"type":"string","minLength":1}, "block_id":{"type":"string","minLength":1},
                "take":{"type":"integer","minimum":0,"maximum":u32::MAX}
            }), &["pid","snapshot","block_id","take"]),
            call: |args| {
                only(args, &["snapshot","block_id","take"])?;
                let mut body = block_body(args)?;
                body["take"] = take_number(args, "take")?;
                post(director_path(args, "pronunciation")?, body)
            },
        },
        Tool {
            name: CANDIDATE,
            description: "Only with explicit consent for synthesis and any cost, queue one inactive alternative using the existing local engine. Optional check runs within the job. Use studio_wait with job_id until terminal; never resubmit on timeout or failure.",
            schema: || strict(json!({
                "pid":pid(), "snapshot":{"type":"string","minLength":1}, "block_id":{"type":"string","minLength":1},
                "voice":{"type":"string","minLength":1}, "rate":{"type":"number","exclusiveMinimum":0},
                "check":{"type":"boolean"}
            }), &["pid","snapshot","block_id"]),
            call: |args| {
                only(args, &["snapshot","block_id","voice","rate","check"])?;
                let mut body = block_body(args)?;
                if let Some(voice) = args.get("voice") {
                    component(args, "voice")?;
                    body["voice"] = voice.clone();
                }
                if let Some(rate) = args.get("rate") {
                    if !rate.as_f64().is_some_and(|n| n.is_finite() && n > 0.0) {
                        return Err("'rate' must be a positive finite number".into());
                    }
                    body["rate"] = rate.clone();
                }
                if let Some(check) = args.get("check") {
                    body["check"] = check.as_bool().ok_or("'check' must be boolean")?.into();
                }
                post(director_path(args, "candidates")?, body)
            },
        },
        Tool {
            name: COMPARE,
            description: "Prepare blind a/b clips over the shared interval. Use the finished job's take as candidate. Keep comparison_token for the listener's decision; never identify sides or substitute a missing side.",
            schema: || {
                let mut schema = strict(json!({
                    "pid":pid(), "snapshot":{"type":"string","minLength":1}, "block_id":{"type":"string","minLength":1},
                    "candidate":{"type":"integer","minimum":0,"maximum":u32::MAX},
                    "against":{"type":"string","enum":["current","approved","baseline"]},
                    "baseline_id":{"type":"string","pattern":"^[0-9A-Fa-f]{32}$"}
                }), &["pid","snapshot","block_id","candidate","against"]);
                schema["if"] = json!({"properties":{"against":{"const":"baseline"}}});
                schema["then"] = json!({"required":["baseline_id"]});
                schema["else"] = json!({"not":{"required":["baseline_id"]}});
                schema
            },
            call: |args| {
                only(args, &["snapshot","block_id","candidate","against","baseline_id"])?;
                let mut body = block_body(args)?;
                body["candidate"] = take_number(args, "candidate")?;
                match args["against"].as_str() {
                    Some("baseline") => {
                        let id = args["baseline_id"].as_str()
                            .filter(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
                            .ok_or("A baseline requires a 32-digit hexadecimal baseline_id")?;
                        body["baseline_id"] = id.into();
                    }
                    Some("current" | "approved") if args.get("baseline_id").is_none() => {}
                    _ => return Err("Choose current or approved without baseline_id, or baseline with baseline_id".into()),
                }
                body["against"] = args["against"].clone();
                post(director_path(args, "compare")?, body)
            },
        },
        Tool {
            name: DECISION,
            description: "Submit only the listener's explicit choice for this blind pair once. a or b can change the active take; tie and close do not. On 409 review again and ask anew, never replay.",
            schema: || strict(json!({
                "pid":pid(), "comparison_token":{"type":"string","minLength":1},
                "choice":{"type":"string","enum":["a","b","tie","close"]}
            }), &["pid","comparison_token","choice"]),
            call: |args| {
                only(args, &["comparison_token","choice"])?;
                component(args, "comparison_token")?;
                if !matches!(args["choice"].as_str(), Some("a" | "b" | "tie" | "close")) {
                    return Err("An explicit listener choice is required: a, b, tie or close".into());
                }
                post(director_path(args, "compare/decision")?, json!({
                    "comparison_token":args["comparison_token"], "choice":args["choice"]
                }))
            },
        },
    ]
}
