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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyPreview {
    pid: String,
    preview_id: String,
    rev: u64,
}

pub(super) const COPY: Tool = Tool {
    name: "listen_process_copy",
    description: "On explicit request, create a new untranscribed Listening project and WAV export from a single preview track. Returns project_id and export_file.",
    schema: || json!({
        "type":"object","additionalProperties":false,"required":["pid","preview_id","rev"],
        "properties":{
            "pid":{"type":"string"},
            "preview_id":{"type":"string","pattern":"^[0-9a-f]{32}$"},
            "rev":{"type":"integer","minimum":0,"maximum":process::MAX_REV}
        }
    }),
    call: |args| {
        if !args.is_object() {
            return Err("expected copy arguments".into());
        }
        let CopyPreview { pid, preview_id, rev } = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        if !crate::platform::workspace::is_pid(&pid) || !process::preview::valid_id(&preview_id) || rev > process::MAX_REV {
            return Err("invalid preview identity or revision".into());
        }
        post(format!("/listen/{pid}/process/{preview_id}/copy"), json!({"rev":rev}))
    },
};

pub(super) fn tools() -> [Tool; 2] {
    [
        Tool {
            name: "listen_process",
            description: "Preview isolated speech (roformer), or explicitly separate instruments on your own authorized recording using a selected DeFormer route and profile. Use listen_get's _studio_rev. Follow job_id with job_get or job_cancel.",
            schema: || json!({
                "type":"object","additionalProperties":false,
                "required":["pid","operation","model","rev","start","end"],
                "properties":{
                    "pid":{"type":"string"},
                    "operation":{"type":"string","enum":["isolate_speech","separate_instruments"]},
                    "model":{"type":"string","pattern":"^(roformer|r1-[a-f0-9]{64})$"},
                    "profile":{"type":"object","additionalProperties":false,
                        "required":["selection","release_id","generation"],
                        "properties":{
                            "release_id":{"type":"string","minLength":1},
                            "generation":{"type":"string","minLength":1},
                            "plannedTargetId":{"type":"string"},"revision":{"type":"string"},
                            "selection":{"type":"object","additionalProperties":false,"required":["route_id"],
                                "properties":{
                                    "route_id":{"type":"string","pattern":"^r1-[a-f0-9]{64}$"},
                                    "targetId":{"type":"string"},
                                    "session":{"type":"object","maxProperties":0},
                                    "request":{"type":"object","additionalProperties":false,
                                        "properties":{"audio_chunk_overlap_sec":{"type":"number","minimum":0,"maximum":3.9,"default":2}}}
                                }}
                        }},
                    "rev":{"type":"integer","minimum":0,"maximum":process::MAX_REV},
                    "start":{"type":"number","minimum":0},
                    "end":{"type":"number","exclusiveMinimum":0}
                }
            }),
            call: |args| {
                if !args.is_object() {
                    return Err("expected preview arguments".into());
                }
                if args["operation"] == "separate_instruments" {
                    let mut body = args.clone();
                    let pid = body.as_object_mut().ok_or("invalid preview arguments")?.remove("pid")
                        .ok_or("invalid pid")?;
                    let pid = pid.as_str().filter(|id| crate::platform::workspace::is_pid(id)).ok_or("invalid pid")?;
                    process::deformer::parse(&serde_json::to_vec(&body).map_err(|e| e.to_string())?)?;
                    return post(format!("/listen/{pid}/process"), body);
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
