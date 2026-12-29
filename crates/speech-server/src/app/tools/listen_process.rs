use super::*;
use crate::listening::process;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    pid: String,
    operation: String,
    model: String,
    rev: u64,
    start: f64,
    end: f64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Audio {
    pid: String,
    preview_id: String,
    index: u32,
}

pub(super) fn tools() -> [Tool; 2] {
    [
        Tool {
            name: "listen_process",
            description: "Preview isolated speech in a Listening source range, without editing. Use listen_get's _studio_rev. Follow job_id with job_get or job_cancel.",
            schema: || json!({
                "type":"object","additionalProperties":false,
                "required":["pid","operation","model","rev","start","end"],
                "properties":{
                    "pid":{"type":"string"},
                    "operation":{"type":"string","enum":["isolate_speech"]},
                    "model":{"type":"string","enum":["roformer"]},
                    "rev":{"type":"integer","minimum":0,"maximum":process::MAX_REV},
                    "start":{"type":"number","minimum":0},
                    "end":{"type":"number","exclusiveMinimum":0}
                }
            }),
            call: |args| {
                if !args.is_object() {
                    return Err("expected preview arguments".into());
                }
                let Preview { pid, operation, model, rev, start, end } = serde_json::from_value(args.clone())
                    .map_err(|e| format!("invalid preview arguments: {e}"))?;
                if !crate::platform::workspace::is_pid(&pid) {
                    return Err("invalid pid".into());
                }
                if operation != "isolate_speech" || model != "roformer" {
                    return Err("only isolate_speech with roformer is allowed for preview".into());
                }
                let request = process::Request { operation, model, rev, start, end };
                request.validate()?;
                post(format!("/listen/{pid}/process"), json!(request))
            },
        },
        Tool {
            name: "listen_process_audio",
            description: "Get a WAV preview track as a file by Listening project, preview_id and zero-based track index.",
            schema: || json!({
                "type":"object","additionalProperties":false,"required":["pid","preview_id","index"],
                "properties":{
                    "pid":{"type":"string"},
                    "preview_id":{"type":"string","pattern":"^[0-9a-f]{32}$"},
                    "index":{"type":"integer","minimum":0,"maximum":u32::MAX}
                }
            }),
            call: |args| {
                if !args.is_object() {
                    return Err("expected preview audio arguments".into());
                }
                let Audio { pid, preview_id, index } = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
                if !crate::platform::workspace::is_pid(&pid) || !process::preview::valid_id(&preview_id) {
                    return Err("invalid preview identity".into());
                }
                get(format!("/listen/{pid}/process/{preview_id}/{index}"))
            },
        },
    ]
}
