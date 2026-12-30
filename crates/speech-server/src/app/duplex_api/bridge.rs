use super::*;
use axum::body::{BodyDataStream, Bytes};
use futures_util::StreamExt;
use tokio::sync::{watch, Mutex as AsyncMutex};

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;

const LIMIT: usize = 1024 * 1024;

pub struct NativeDuplex {
    owner: LivePlayer,
    active: AsyncMutex<Option<Active>>,
    revoke: tokio::sync::Notify,
}

struct Active {
    id: String,
    epoch: u64,
    profile: String,
    stream: Option<Arc<Mutex<Reader>>>,
    ended: bool,
    cancel: watch::Sender<()>,
}

impl Active {
    fn matches(&self, value: &Value) -> bool {
        value["session_id"] == self.id && value["epoch"].as_u64() == Some(self.epoch)
    }
}

fn exact(value: &Value, keys: &[&str]) -> bool {
    value.as_object().is_some_and(|map| map.len() == keys.len() && keys.iter().all(|k| map.contains_key(*k)))
}

async fn checked(response: Response) -> Result<Response, String> {
    if response.status().is_success() { return Ok(response); }
    let value = object(response).await?;
    let code = value["reason_code"].as_str().or_else(|| value["error"].as_str())
        .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_lowercase() || c == b'_' || c.is_ascii_digit()))
        .ok_or("live_response")?;
    Err(code.to_owned())
}

async fn object(response: Response) -> Result<Value, String> {
    let bytes = axum::body::to_bytes(response.into_body(), LIMIT).await.map_err(|_| "live_response")?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| "live_response")?;
    if !value.is_object() { return Err("live_response".into()); }
    Ok(value)
}

impl NativeDuplex {
    pub fn new() -> Self {
        Self {
            owner: AppState::live_player(),
            active: AsyncMutex::new(None),
            revoke: tokio::sync::Notify::new(),
        }
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.owner.0.lock().unwrap_or_else(|p| p.into_inner()).session.upgrade()
    }

    fn authorized(&self) -> Result<(), String> {
        if self.owner.0.lock().map_err(|_| "live_unavailable")?.revoked {
            return Err("session_closed".into());
        }
        Ok(())
    }

    async fn delete(&self, session: &Session) -> Result<Value, String> {
        let uri = format!("/speech/listen?session_id={}&epoch={}", session.id, session.epoch);
        let response = self.owner.dispatch(Method::DELETE, &uri, None).await?;
        let reply = object(checked(response).await?).await?;
        if !(reply["stopped"] == true && reply["session_id"] == session.id && reply["epoch"] == session.epoch)
            && !(reply["pid"] == session.pid && reply["lines"].is_u64()) {
            return Err("live_response".into());
        }
        Ok(reply)
    }

    pub async fn close(&self) {
        self.owner.0.lock().unwrap_or_else(|p| p.into_inner()).revoked = true;
        self.revoke.notify_one();
        let mut slot = self.active.lock().await;
        slot.take();
        if let Some(session) = self.session() {
            session.cancel();
            if self.delete(&session).await.is_err() {
                tracing::warn!("duplex owner detached without stop acknowledgement");
            }
        }
    }

    pub async fn call(&self, operation: &str, body: Value) -> Result<Value, String> {
        let mut slot = self.active.lock().await;
        self.authorized()?;
        if operation == "start" {
            if native_profile(&body) != Ok(true) { return Err("bad_live_profile".into()); }
            if slot.as_ref().is_some_and(|a| !a.ended) { return Err("busy".into()); }
            slot.take();
            // The handler records ownership before returning, even if revocation wins the reply race.
            let start = async {
                let response = self.owner.dispatch(Method::POST, "/speech/listen", Some(body.clone())).await?;
                let info = object(checked(response).await?).await?;
                let session = self.session().ok_or("live_response")?;
                let profile = if session.output.lock().map_err(|_| "live_unavailable")?.haru { HARU } else { UNIT };
                if info["profile"] != profile || body["profile"] != profile || info["session_id"] != session.id
                    || info["epoch"].as_u64() != Some(session.epoch) || session.epoch == 0 {
                    return Err("live_response".to_owned());
                }
                self.authorized()?;
                *slot = Some(Active {
                    id: session.id.clone(), epoch: session.epoch, profile: profile.to_owned(),
                    stream: None, ended: false, cancel: watch::channel(()).0,
                });
                Ok(info)
            };
            let result = tokio::select! {
                biased;
                _ = self.revoke.notified() => Err("session_closed".to_owned()),
                result = start => result,
            };
            if result.is_err() {
                if let Some(session) = self.session() { session.cancel(); }
            }
            return result;
        }

        let active = slot.as_mut().ok_or("session_closed")?;
        if !active.matches(&body) { return Err("stale_session".into()); }
        match operation {
            "open" if exact(&body, &["session_id", "epoch", "profile"]) => {
                if body["profile"] != active.profile { return Err("stale_session".into()); }
                if active.ended { return Err("session_closed".into()); }
                if active.stream.is_some() { return Err("busy".into()); }
                let uri = format!("/speech/live?profile={}&session_id={}&epoch={}", active.profile, active.id, active.epoch);
                let opened = async {
                    let response = checked(self.owner.dispatch(Method::GET, &uri, None).await?).await?;
                    if !response.headers().get("content-type").is_some_and(|v| v == "text/event-stream") {
                        return Err("live_response".to_owned());
                    }
                    self.authorized()?;
                    Ok(Reader::new(response))
                }.await;
                let reader = match opened {
                    Ok(reader) => reader,
                    Err(reason) => {
                        active.ended = true;
                        if let Some(session) = self.session() { session.cancel(); }
                        return Err(reason);
                    }
                };
                active.stream = Some(Arc::new(Mutex::new(reader)));
                Ok(json!({"ok":true}))
            }
            "next" if exact(&body, &["session_id", "epoch"]) => {
                let stream = active.stream.clone().ok_or("stream_required")?;
                if active.cancel.receiver_count() != 0 { return Err("busy".into()); }
                let mut cancelled = active.cancel.subscribe();
                drop(slot);
                // All partial input lives in Reader, so a pending poll can release the lock.
                let read = std::future::poll_fn(|cx| {
                    use std::future::Future;
                    let mut reader = stream.lock().map_err(|_| "stream_failed".to_owned())?;
                    let next = std::pin::pin!(reader.next(&body));
                    next.poll(cx)
                });
                let result = tokio::select! {
                    biased;
                    _ = cancelled.changed() => return Err("session_closed".into()),
                    event = read => event,
                };
                self.authorized()?;
                let mut slot = self.active.lock().await;
                let active = slot.as_mut().filter(|a| a.matches(&body)).ok_or("stale_session")?;
                if result.is_err() || result.as_ref().is_ok_and(|event| event["kind"] == "session_end") {
                    active.ended = true;
                    active.stream.take();
                }
                result
            }
            "stop" if exact(&body, &["session_id", "epoch"]) => {
                slot.take();
                let session = self.session().ok_or("session_closed")?;
                if body["session_id"] != session.id || body["epoch"] != session.epoch { return Err("stale_session".into()); }
                let result = self.delete(&session).await;
                if result.is_err() { session.cancel(); }
                result
            }
            "mute" | "playback" => {
                let path = if operation == "mute" {
                    if !exact(&body, &["session_id", "epoch", "toggle"]) || body["toggle"] != true {
                        return Err("bad_request".into());
                    }
                    "/speech/listen/mute"
                } else {
                    if !body["interrupted"].is_boolean() { return Err("bad_playback".into()); }
                    Receipt::parse(&body)?;
                    "/speech/listen/playback"
                };
                let response = self.owner.dispatch(Method::POST, path, Some(body.clone())).await?;
                let reply = object(checked(response).await?).await?;
                self.authorized()?;
                if operation == "mute" && (!active.matches(&reply) || !reply["muted"].is_boolean())
                    || operation == "playback" && reply["played_frames"] != body["played_frames"] {
                    return Err("live_response".into());
                }
                Ok(reply)
            }
            _ => Err("bad_request".into()),
        }
    }
}

struct Reader {
    source: BodyDataStream,
    chunk: Bytes,
    message: Vec<u8>,
    seq: u64,
}

impl Reader {
    fn new(response: Response) -> Self {
        Self { source: response.into_body().into_data_stream(), chunk: Bytes::new(), message: Vec::new(), seq: 0 }
    }

    async fn next(&mut self, key: &Value) -> Result<Value, String> {
        loop {
            if self.chunk.is_empty() {
                self.chunk = self.source.next().await.ok_or("stream_closed")?.map_err(|_| "stream_failed")?;
                continue;
            }
            let count = self.chunk.iter().position(|b| *b == b'\n').map_or(self.chunk.len(), |i| i + 1);
            if count > LIMIT - self.message.len() { return Err("event_too_large".into()); }
            self.message.extend_from_slice(&self.chunk.split_to(count));
            if !self.message.ends_with(b"\n") { continue; }
            if self.message.ends_with(b"\r\n") {
                self.message.pop();
                *self.message.last_mut().unwrap() = b'\n';
            }
            if self.message == b"\n" { self.message.clear(); continue; }
            if !self.message.ends_with(b"\n\n") { continue; }
            let text = std::str::from_utf8(&self.message).map_err(|_| "invalid_event")?;
            let mut data = String::new();
            for line in text.lines() {
                if line.is_empty() || line.starts_with(':') { continue; }
                let part = line.strip_prefix("data:").ok_or("invalid_event")?;
                data.push_str(part);
                data.push('\n');
            }
            self.message.clear();
            if data.is_empty() { continue; }
            let event: Value = serde_json::from_str(&data).map_err(|_| "invalid_event")?;
            let seq = self.seq.checked_add(1).ok_or("invalid_event")?;
            if event["session_id"] != key["session_id"] || event["epoch"] != key["epoch"]
                || event["seq"].as_u64() != Some(seq)
                || !matches!(event["kind"].as_str(), Some("reply_start" | "text" | "pcm" | "yield" | "reply_end" | "error" | "session_end")) {
                return Err("invalid_event".into());
            }
            self.seq = seq;
            return Ok(event);
        }
    }
}
