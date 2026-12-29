use super::*;
use std::collections::HashSet;

const REVIEW: &str = "project_director_review";
const PREVIEWS: &str = "project_director_previews";
const FILE: &str = "project_director_preview_file";
const PRONUNCIATION: &str = "project_director_pronunciation";
const CANDIDATE: &str = "project_director_candidate";
const COMPARE: &str = "project_director_compare";
const DECISION: &str = "project_director_compare_decision";
const ANNOTATIONS: &str = "project_director_annotations";
const SAVE: &str = "project_director_annotation_save";
const DELETE: &str = "project_director_annotation_delete";
const SIGNAL: &str = "project_director_decision";
const BASELINES: &str = "project_director_baselines";
const CREATE: &str = "project_director_baseline_create";
const REPLACE: &str = "project_director_baseline_replace";
const DIFF: &str = "project_director_baseline_compare";

pub(super) fn annotations(name: &str) -> Option<Value> {
    let read = match name {
        REVIEW | PREVIEWS | FILE | PRONUNCIATION | COMPARE | ANNOTATIONS | BASELINES | DIFF => true,
        CANDIDATE | DECISION | SAVE | DELETE | SIGNAL | CREATE | REPLACE => false,
        _ => return None,
    };
    Some(json!({
        "title": name.replace('_', " "),
        "readOnlyHint": read, "idempotentHint": read,
        "destructiveHint": matches!(name, DECISION | SAVE | DELETE | SIGNAL | REPLACE), "openWorldHint": name == CANDIDATE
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
    only_fields(args, fields, true)
}

fn only_fields(args: &Value, fields: &[&str], allow_pid: bool) -> Result<(), String> {
    let values = args.as_object().ok_or("Expected an object")?;
    if values.keys().any(|key| !(allow_pid && key == "pid") && !fields.contains(&key.as_str())) {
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

fn verbatim<'a>(args: &'a Value, field: &str) -> Result<&'a str, String> {
    args[field].as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| format!("'{field}' is required"))
}

fn director_id<'a>(args: &'a Value, field: &str) -> Result<&'a str, String> {
    let id = verbatim(args, field)?;
    let value = id.trim();
    let location = value.split_once(':').is_some_and(|(prefix, rest)| {
        if let Ok(authority) = value.parse::<axum::http::uri::Authority>() {
            let host = authority.host();
            if authority.port_u16().is_some() && (host.contains(['.', '[']) || host.eq_ignore_ascii_case("localhost")) {
                return true;
            }
        }
        if !prefix.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            || !prefix.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
        {
            return false;
        }
        let scheme = prefix.to_ascii_lowercase();
        if prefix.len() == 1 || matches!(scheme.as_str(), "file" | "javascript" | "blob") { return true; }
        if matches!(scheme.as_str(), "http" | "https" | "ftp" | "ws" | "wss") {
            return reqwest::Url::parse(value).is_ok_and(|url| url.has_host());
        }
        // A colon in an imported cue number, time code or compound label is not a URL.
        if rest.contains(char::is_whitespace) { return false; }
        if rest.contains(['@', '?', '#', ',', '[']) || rest.contains("%40") { return true; }
        match scheme.as_str() {
            "tel" | "sms" | "facetime" | "callto" => rest.starts_with('+') || rest.starts_with(|c: char| c.is_ascii_digit()),
            "spotify" | "about" => true,
            "microsoft-edge" => rest.starts_with("about:") || !rest.contains(':'),
            "stun" | "stuns" | "turn" | "turns" | "iax" | "sip" | "sips" => {
                rest.parse::<axum::http::uri::Authority>().is_ok_and(|a| a.host() == rest || a.port_u16().is_some())
            }
            _ if rest.contains(':') => prefix.contains('+') || rest.split_once(':').is_some_and(|(host, port)| {
                (host.contains('.') || host.eq_ignore_ascii_case("localhost")) && port.parse::<u16>().is_ok()
            }),
            "ms-settings" | "ms-windows-store" | "ms-calculator" | "shell" | "search-ms"
            | "bingmaps" | "bitcoin" | "ethereum" | "lightning" | "payto" => true,
            _ => rest.eq_ignore_ascii_case("localhost") || rest.parse::<std::net::Ipv4Addr>().is_ok()
                || rest.contains('.') && rest.bytes().any(|c| c.is_ascii_alphabetic()),
        }
    });
    if location || value.starts_with('/') || value.contains('\\') || value.contains(":/")
        || value.split('/').any(|part| matches!(part, "." | ".."))
        || field == "id" && value.contains('/')
        || field == "block_id" && value.to_ascii_lowercase().ends_with(".wav")
    {
        return Err(format!("'{field}' must be a project identifier, not a path or URL"));
    }
    Ok(id)
}

fn revision(args: &Value) -> Result<u64, String> {
    args["revision"].as_u64().ok_or_else(|| "'revision' must be a nonnegative integer".into())
}

fn revision_schema() -> Value {
    json!({"type":"integer","minimum":0,"maximum":u64::MAX,"description":"Expected project revision, including zero."})
}

fn baseline_schema(fields: &[&str]) -> Value {
    let mut properties = json!({});
    for &field in fields {
        properties[field] = match field {
            "pid" => pid(),
            "revision" | "baseline_revision" => json!({"type":"integer","minimum":0,"maximum":u64::MAX}),
            "name" => json!({"type":"string","minLength":1,"maxLength":120}),
            _ => json!({"type":"string","minLength":1}),
        };
    }
    strict(properties, fields)
}

fn baseline_revision(args: &Value, key: &str) -> Result<u64, String> {
    args[key].as_u64().ok_or_else(|| format!("'{key}' must be an unsigned integer"))
}

fn baseline_write(args: &Value) -> Result<Value, String> {
    let name = verbatim(args, "name")?;
    if name.chars().count() > 120 || name.chars().any(char::is_control)
        || name.contains(['/', '\\', ':']) || matches!(name.trim(), "." | "..")
    {
        return Err("Invalid baseline name".into());
    }
    Ok(json!({"chapter":verbatim(args,"chapter")?, "snapshot":verbatim(args,"snapshot")?,
        "name":name, "revision":baseline_revision(args,"revision")?}))
}

pub(super) fn tools() -> [Tool; 15] {
    [
        Tool {
            name: BASELINES,
            description: "List chapter baselines by ID. Use the top-level snapshot and project revision for the current chapter, not a saved entry's snapshot.",
            schema: || baseline_schema(&["pid","chapter"]),
            call: |args| {
                only(args, &["chapter"])?;
                let chapter = verbatim(args, "chapter")?.to_owned();
                get(director_path(args, "baselines")? + &query(&[("chapter", Some(chapter))]))
            },
        },
        Tool {
            name: CREATE,
            description: "Save a new local chapter baseline and advance the project revision. Equal names create distinct IDs. Never replay; on conflict list again and ask.",
            schema: || baseline_schema(&["pid","chapter","name","snapshot","revision"]),
            call: |args| {
                only(args, &["chapter","name","snapshot","revision"])?;
                post(director_path(args, "baselines")?, baseline_write(args)?)
            },
        },
        Tool {
            name: REPLACE,
            description: "Overwrite only the explicitly confirmed ID after comparison. Supply its baseline_revision and the current project revision and snapshot. On conflict list again and ask; never replay.",
            schema: || baseline_schema(&["pid","id","chapter","name","snapshot","revision","baseline_revision"]),
            call: |args| {
                only(args, &["id","chapter","name","snapshot","revision","baseline_revision"])?;
                let id = segment(&component(args, "id")?);
                let mut body = baseline_write(args)?;
                body["baseline_revision"] = baseline_revision(args, "baseline_revision")?.into();
                send(Method::PUT, director_path(args, &format!("baselines/{id}"))?, body)
            },
        },
        Tool {
            name: DIFF,
            description: "Compare a saved ID with the current chapter snapshot without writing. Read block changes, moves and saved measurements; missing or changed source is unavailable, not a zero delta.",
            schema: || baseline_schema(&["pid","id","chapter","snapshot"]),
            call: |args| {
                only(args, &["id","chapter","snapshot"])?;
                let id = segment(&component(args, "id")?);
                post(director_path(args, &format!("baselines/{id}/compare"))?, json!({
                    "chapter":verbatim(args,"chapter")?, "snapshot":verbatim(args,"snapshot")?
                }))
            },
        },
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
                    body["chapter"] = verbatim(args, "chapter")?.into();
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
            name: ANNOTATIONS,
            description: "List this project's director annotations, invalid_ids and revision, even before synthesis. Read before changing a plan.",
            schema: || strict(json!({"pid":pid()}), &["pid"]),
            call: |args| {
                only(args, &[])?;
                get(director_path(args, "annotations")?)
            },
        },
        Tool {
            name: SAVE,
            description: "Create (omit id) or replace one annotation by stable id. Pass the listed revision and an ordered chapter range. Choose one plan: tempo (positive integer target_wpm), pause (integer pause_ms 0–10000 between adjacent blocks), note (nonblank text), or reference (project block_id, optional integer take, never a file). Planning needs no synthesis and changes neither block pauses nor QC, approval or active takes. On 409 read again and ask anew.",
            schema: || {
                let id = json!({"type":"string","minLength":1,"pattern":"\\S"});
                let tempo = strict(json!({
                    "kind":{"type":"string","enum":["tempo"]},
                    "target_wpm":{"type":"integer","minimum":1,"maximum":u32::MAX}
                }), &["kind","target_wpm"]);
                let pause = strict(json!({
                    "kind":{"type":"string","enum":["pause"]},
                    "pause_ms":{"type":"integer","minimum":0,"maximum":10000}
                }), &["kind","pause_ms"]);
                let note = strict(json!({
                    "kind":{"type":"string","enum":["note"]},"text":id
                }), &["kind","text"]);
                let reference = strict(json!({
                    "kind":{"type":"string","enum":["reference"]},"block_id":id,
                    "take":{"type":"integer","minimum":0,"maximum":u32::MAX,
                        "description":"Omit for block-only references. Check invalid_ids before editing. An invalid numeric take may have been reused; verify the current recording and obtain explicit user confirmation before rebinding, even for a range-only edit."}
                }), &["kind","block_id"]);
                strict(json!({
                    "pid":pid(),"revision":revision_schema(),"id":id,"chapter":id,"start_id":id,"end_id":id,
                    "plan":{"type":"object","oneOf":[tempo,pause,note,reference]}
                }), &["pid","chapter","start_id","end_id","plan"])
            },
            call: |args| {
                only(args, &["revision","id","chapter","start_id","end_id","plan"])?;
                let plan = &args["plan"];
                let mut intent = match plan["kind"].as_str() {
                    Some("tempo") => {
                        only_fields(plan, &["kind","target_wpm"], false)?;
                        let rate = plan["target_wpm"].as_u64().filter(|n| (1..=u64::from(u32::MAX)).contains(n))
                            .ok_or("'target_wpm' must be a positive 32-bit integer")?;
                        json!({"target_wpm":rate})
                    }
                    Some("pause") => {
                        only_fields(plan, &["kind","pause_ms"], false)?;
                        let pause = plan["pause_ms"].as_u64().filter(|n| *n <= 10000)
                            .ok_or("'pause_ms' must be an integer from 0 to 10000")?;
                        json!({"pause_ms":pause})
                    }
                    Some("note") => {
                        only_fields(plan, &["kind","text"], false)?;
                        json!({"text":verbatim(plan, "text")?})
                    }
                    Some("reference") => {
                        only_fields(plan, &["kind","block_id","take"], false)?;
                        let mut reference = json!({"block_id":director_id(plan, "block_id")?});
                        if plan.get("take").is_some() {
                            reference["take"] = take_number(plan, "take")?;
                        }
                        reference
                    }
                    _ => return Err("Choose one plan kind: tempo, pause, note or reference".into()),
                };
                intent["kind"] = plan["kind"].clone();
                let mut body = json!({
                    "chapter":verbatim(args, "chapter")?, "start_id":verbatim(args, "start_id")?,
                    "end_id":verbatim(args, "end_id")?, "plan":intent
                });
                if args.get("id").is_some() {
                    body["id"] = director_id(args, "id")?.into();
                }
                if args.get("revision").is_some() {
                    body["revision"] = revision(args)?.into();
                }
                post(director_path(args, "annotations")?, body)
            },
        },
        Tool {
            name: DELETE,
            description: "Remove one director annotation by stable id, not the project. Supply its listed revision. On 409 reread and confirm again.",
            schema: || strict(json!({
                "pid":pid(),"id":{"type":"string","minLength":1},"revision":revision_schema()
            }), &["pid","id"]),
            call: |args| {
                only(args, &["id","revision"])?;
                let id = segment(director_id(args, "id")?);
                let expected = args.get("revision").map(|_| revision(args).map(|n| n.to_string())).transpose()?;
                let suffix = query(&[("revision", expected)]);
                let path = director_path(args, &format!("annotations/{id}{suffix}"))?;
                Ok(Call { method:Method::DELETE, path, payload:Payload::None })
            },
        },
        Tool {
            name: SIGNAL,
            description: "Record or replace the user's accept, fix or dismiss decision and optional string remark for one signal. Copy revision, snapshot and fingerprint from the same review. Does not edit QC, approve or switch takes. Absence from a partial report does not mean fixed. On 409 review and ask again; never replay.",
            schema: || strict(json!({
                "pid":pid(),"revision":revision_schema(),"snapshot":{"type":"string","minLength":1},
                "fingerprint":{"type":"string","minLength":1},"decision":{"type":"string","enum":["accept","fix","dismiss"]},
                "remark":{"type":"string"}
            }), &["pid","revision","snapshot","fingerprint","decision"]),
            call: |args| {
                only(args, &["revision","snapshot","fingerprint","decision","remark"])?;
                if !matches!(args["decision"].as_str(), Some("accept" | "fix" | "dismiss")) {
                    return Err("One signal decision is required: accept, fix or dismiss".into());
                }
                component(args, "snapshot")?;
                component(args, "fingerprint")?;
                let mut body = json!({
                    "revision":revision(args)?, "snapshot":args["snapshot"],
                    "fingerprint":args["fingerprint"], "decision":args["decision"]
                });
                if let Some(remark) = args.get("remark") {
                    body["remark"] = remark.as_str().ok_or("'remark' must be a string")?.into();
                }
                post(director_path(args, "decisions")?, body)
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
