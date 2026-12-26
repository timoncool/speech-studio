use super::*;
use std::collections::HashSet;

const REVIEW: &str = "project_director_review";
const PREVIEWS: &str = "project_director_previews";
const FILE: &str = "project_director_preview_file";

pub(super) fn annotations(name: &str) -> Option<Value> {
    matches!(name, REVIEW | PREVIEWS | FILE).then(|| json!({
        "title": name.replace('_', " "),
        "readOnlyHint": true, "idempotentHint": true,
        "destructiveHint": false, "openWorldHint": false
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

pub(super) fn tools() -> [Tool; 3] {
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
            description: "Save one complete preview WAV to agent-files and return {file,mime,bytes}, not a project export. Use only the opaque token at the end of this project's project_director_previews URL, never a URL or file path.",
            schema: || object(json!({
                "pid": pid(),
                "token": {"type":"string","minLength":1}
            }), &["pid", "token"]),
            call: |args| {
                let token = component(args, "token")?;
                get(director_path(args, &format!("previews/{}", segment(&token)))?)
            },
        },
    ]
}
