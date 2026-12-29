use super::*;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Owner(pub(super) Uuid);

// MCP has no authenticated client identity. Only an in-process call can carry
// this extension; neither a window mark nor the shared agent actor owns a trial.
pub(crate) async fn track(request: Request<Body>, next: axum::middleware::Next) -> Response {
    let Some(Owner(key)) = request.extensions().get::<Owner>() else {
        return window::track(request, next).await;
    };
    if !by_agent(request.headers()) || !matches!((request.method().as_str(), request.uri().path()),
        ("POST", "/voices/transfer" | "/voices/transfer/keep") | ("GET", "/voices/transfer/sample"))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    crate::app::RequestContext::new(format!("transfer:{key}"), None).run(next.run(request)).await
}

fn owner(args: &Value) -> Result<Uuid, String> {
    Uuid::parse_str(&text(args, "preview_key")?).map_err(|_| "invalid preview_key".into())
}

fn fields(args: &Value, allowed: &[&str]) -> Result<(), String> {
    if !args.as_object().is_some_and(|map| map.keys().all(|key| allowed.contains(&key.as_str()))) {
        return Err("unexpected transfer arguments".into());
    }
    Ok(())
}

pub(super) fn tools() -> [Tool; 5] {
    [
        Tool {
            name: "voice_transfer_reference",
            description: "Private reference selection requires the author window. Agents cannot select or read a window's cut.",
            schema: || object(json!({"name":{"type":"string"},"source":{"type":"string"},
                "span":{"type":"object","properties":{"start":{"type":"integer"},"end":{"type":"integer"}},"required":["start","end"]},
                "lang":{"type":"string"},"draft":{"type":"string"}}), &["name","source","span","lang"]),
            call: |args| post("/voices/transfer/reference".into(), args.clone()),
        },
        Tool {
            name: "voice_transfer_suggest",
            description: "Private text suggestions require the author window. No MCP confirmation or external send.",
            schema: || object(json!({"action":{"type":"string","enum":["prepare","cancel"]},
                "input":{"type":"object"},"token":{"type":"string"}}), &["action"]),
            call: |args| {
                if !matches!(args["action"].as_str(), Some("prepare" | "cancel")) {
                    return Err("transfer_window_only: only the author can confirm sending text".into());
                }
                post("/voices/transfer/suggest".into(), args.clone())
            },
        },
        Tool {
            name: "voice_transfer",
            description: "Generate a local Qwen library voice preview. Retain preview_key privately and wait for job_id. Does not save.",
            schema: || object(json!({"source":{"type":"string"},"lang":{"type":"string"},
                "text":{"type":"string","maxLength":240}}), &["source","lang","text"]),
            call: |args| {
                fields(args, &["source","lang","text"])?;
                Ok(Call {
                    method: Method::POST,
                    path: "/voices/transfer".into(),
                    payload: Payload::Transfer { owner: Uuid::new_v4(), body: Some(args.clone()) },
                })
            },
        },
        Tool {
            name: "voice_transfer_sample",
            description: "Get the local preview file with the completed job's result id and the original private preview_key.",
            schema: || object(json!({"id":{"type":"string"},"preview_key":{"type":"string","format":"uuid"}}),
                &["id","preview_key"]),
            call: |args| {
                fields(args, &["id","preview_key"])?;
                Ok(Call {
                    method: Method::GET,
                    path: format!("/voices/transfer/sample?id={}", segment(&text(args, "id")?)),
                    payload: Payload::Transfer { owner: owner(args)?, body: None },
                })
            },
        },
        Tool {
            name: "voice_transfer_keep",
            description: "Only after the person listens and explicitly requests saving, keep one preview once with a fresh name.",
            schema: || object(json!({"id":{"type":"string"},"preview_key":{"type":"string","format":"uuid"},
                "name":{"type":"string"}}), &["id","preview_key","name"]),
            call: |args| {
                fields(args, &["id","preview_key","name"])?;
                Ok(Call {
                    method: Method::POST,
                    path: "/voices/transfer/keep".into(),
                    payload: Payload::Transfer { owner: owner(args)?, body: Some(body_without(args, &["preview_key"])) },
                })
            },
        },
    ]
}
