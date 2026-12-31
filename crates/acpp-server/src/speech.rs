//! Speech through `POST /v1/audio/speech` as server-sent events: base64 PCM16 deltas, then `speech.audio.done`.

use crate::sse::{next_event, Event};
use crate::{AcppError, Server};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The voice to clone: a WAV on this computer (no size limit) or WAV bytes sent inline (the server takes up to 5 MiB).
#[derive(Clone, Debug)]
pub enum VoiceRef {
    Path(PathBuf),
    Wav(Vec<u8>),
}

/// One phrase to speak. `options` are the model's request options (Higgs: temperature, top_p, top_k, seed, max_tokens,
/// allow_incomplete_generation, stream_frames_per_event); an option the model does not know is refused by the server.
#[derive(Clone, Debug)]
pub struct SpeechRequest {
    pub model: String,
    pub input: String,
    pub voice_ref: Option<VoiceRef>,
    pub reference_text: Option<String>,
    /// The language of the text, for a model that is told it (Supertonic); `None` for one that finds it.
    pub language: Option<String>,
    pub options: Map<String, Value>,
    /// The longest wait for the next delta; the first one also waits for a lazy model to load.
    pub stall: Duration,
}

/// What the stream's callback tells the client after a delta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Stop,
}

#[derive(Clone, Debug, Default)]
pub struct SpeechDone {
    pub samples: usize,
    pub ttft_ms: Option<f64>,
}

/// A whole phrase: mono samples in [-1, 1].
#[derive(Clone, Debug)]
pub struct Speech {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// The body of a successful answer, or the server's `{"error":{"message","type"}}` as an error.
pub(crate) fn json_or_error(resp: reqwest::blocking::Response) -> Result<Value, AcppError> {
    let status = resp.status();
    let text = resp.text().map_err(|e| AcppError::Io(format!("audiocpp_server answer: {e}")))?;
    if !status.is_success() {
        return Err(server_error(status.as_u16(), &text));
    }
    serde_json::from_str(&text).map_err(|e| AcppError::Protocol(format!("the answer is not JSON ({e}): {}", text.chars().take(300).collect::<String>())))
}

pub(crate) fn server_error(status: u16, body: &str) -> AcppError {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let err = v.get("error");
    let message = err.and_then(|e| e.get("message")).and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| body.chars().take(500).collect());
    let kind = err.and_then(|e| e.get("type")).and_then(Value::as_str).unwrap_or("error").to_string();
    AcppError::Server { status, kind, message }
}

fn pcm16(b64: &str) -> Result<Vec<f32>, AcppError> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| AcppError::Protocol(format!("an audio delta is not base64: {e}")))?;
    if bytes.len() % 2 != 0 {
        return Err(AcppError::Protocol(format!("an audio delta of {} bytes is not PCM16", bytes.len())));
    }
    Ok(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect())
}

/// Feeds the stream's events to `on_delta` until `[DONE]`.
pub(crate) fn read_stream(
    reader: &mut impl std::io::BufRead,
    stall: Duration,
    cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(&[f32]) -> Flow,
) -> Result<SpeechDone, AcppError> {
    let mut done = SpeechDone::default();
    let mut finished = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(AcppError::Cancelled);
        }
        let event = next_event(reader).map_err(|e| match e.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => AcppError::Stalled { secs: stall.as_secs() },
            _ => AcppError::Io(format!("audiocpp_server stream: {e}")),
        })?;
        let Some(event) = event else { return Err(AcppError::Protocol("the stream broke off before [DONE]".into())) };
        if speech_event(event, &mut done, &mut finished, cancel, on_delta, false)? { return Ok(done); }
    }
}

fn speech_event(event: Event, done: &mut SpeechDone, finished: &mut bool, cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(&[f32]) -> Flow, redact_higgs: bool) -> Result<bool, AcppError>
{
    if redact_higgs && cancel.load(Ordering::Acquire) { return Err(AcppError::Cancelled); }
    let data = match event {
        Event::Done if *finished => return Ok(true),
        Event::Done => return Err(AcppError::Protocol("the stream ended before speech.audio.done".into())),
        Event::Data(data) => data,
    };
    let v: Value = serde_json::from_str(&data).map_err(|e| AcppError::Protocol(format!("an event is not JSON ({e})")))?;
    match v.get("type").and_then(Value::as_str) {
        Some("speech.audio.delta") => {
            let audio = v.get("audio").and_then(Value::as_str).ok_or_else(|| AcppError::Protocol("a delta without audio".into()))?;
            let samples = pcm16(audio)?;
            done.samples += samples.len();
            if on_delta(&samples) == Flow::Stop || cancel.load(Ordering::Relaxed) { return Err(AcppError::Cancelled); }
        }
        Some("speech.audio.done") => {
            done.ttft_ms = v.pointer("/timing/ttft_ms").and_then(Value::as_f64);
            *finished = true;
        }
        Some("error") => {
            let original = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("no message");
            let message = if redact_higgs { safe_higgs_error(original) } else { original.to_string() };
            return Err(AcppError::Server { status: 200, kind: "stream_error".into(), message });
        }
        _ => {}
    }
    Ok(false)
}

// Forward only stable diagnostics, never arbitrary server-supplied text or voice payload.
fn safe_higgs_error(message: &str) -> String {
    let text = message.to_ascii_lowercase();
    for marker in ["max_tokens", "out of memory", "failed to allocate", "cudamalloc", " backend requested but "] {
        if text.contains(marker) { return marker.into(); }
    }
    "audiocpp_server reported an error".into()
}

impl Server {
    fn speech_body(req: &SpeechRequest) -> Value {
        let mut body = json!({
            "model": req.model,
            "input": req.input,
            "response_format": "pcm",
            "stream_format": "sse",
        });
        if let Some(v) = &req.voice_ref {
            body["voice_ref"] = match v {
                VoiceRef::Path(p) => json!({ "type": "path", "path": p.to_string_lossy() }),
                VoiceRef::Wav(bytes) => json!({ "type": "base64", "data": base64::engine::general_purpose::STANDARD.encode(bytes) }),
            };
        }
        if let Some(t) = &req.reference_text {
            body["reference_text"] = json!(t);
        }
        if let Some(l) = &req.language {
            body["language"] = json!(l);
        }
        if !req.options.is_empty() {
            body["options"] = Value::Object(req.options.clone());
        }
        body
    }

    /// The local offline speech endpoint of this server instance.
    pub fn speech_wav_endpoint(&self) -> String {
        format!("{}/v1/audio/speech", self.base)
    }

    /// Builds an offline WAV request without requesting streaming from the model.
    pub fn speech_wav_body(req: &SpeechRequest) -> Value {
        let mut body = Self::speech_body(req);
        body["response_format"] = json!("wav");
        body.as_object_mut().expect("speech body is an object").remove("stream_format");
        body
    }

    /// The rate of a model's speech deltas, from its entry.
    pub fn speech_rate(&self, model: &str) -> Result<u32, AcppError> {
        self.config
            .model(model)
            .and_then(|m| m.output_rate)
            .ok_or_else(|| AcppError::Protocol(format!("the model «{model}» has no speech rate in its entry")))
    }

    /// Speaks as a stream: every delta goes to `on_delta` as it arrives. `Flow::Stop`, or `cancel` set, closes the
    /// connection, and the server stops at its next delta.
    pub fn speech_stream(&self, req: &SpeechRequest, cancel: &AtomicBool, on_delta: &mut dyn FnMut(&[f32]) -> Flow) -> Result<SpeechDone, AcppError> {
        Self::send_speech(&self.http, &self.base, self.config.model(&req.model), req, cancel, on_delta)
    }

    // Higgs cancellation must interrupt a pending response header or a partial SSE event.
    // The runtime owns the request and socket; dropping this future drops both before return.
    fn send_higgs(base: &str, req: &SpeechRequest, cancel: &AtomicBool,
        on_delta: &mut dyn FnMut(&[f32]) -> Flow) -> Result<SpeechDone, AcppError>
    {
        if cancel.load(Ordering::Acquire) { return Err(AcppError::Cancelled); }
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
            .map_err(|e| AcppError::Io(format!("HTTP runtime: {e}")))?;
        runtime.block_on(async {
            let client = reqwest::Client::builder().no_proxy()
                .redirect(reqwest::redirect::Policy::none()).retry(reqwest::retry::never()).build()
                .map_err(|e| AcppError::Io(format!("HTTP client: {e}")))?;
            let receive = async {
                let mut response = client.post(format!("{base}/v1/audio/speech"))
                    .header("Accept", "text/event-stream").timeout(req.stall)
                    .json(&Self::speech_body(req)).send().await
                    .map_err(|e| if e.is_timeout() { AcppError::Stalled { secs: req.stall.as_secs() } }
                        else { AcppError::Io(format!("audiocpp_server speech: {e}")) })?;
                let status = response.status();
                const MAX_ERROR_BODY: usize = 8192;
                const MAX_EVENT: usize = 1024 * 1024;
                if !status.is_success() {
                    let mut error_body = Vec::new();
                    while let Some(chunk) = response.chunk().await.map_err(|e| if e.is_timeout() {
                        AcppError::Stalled { secs: req.stall.as_secs() }
                    } else { AcppError::Io(format!("audiocpp_server error response: {e}")) })? {
                        if chunk.len() > MAX_ERROR_BODY - error_body.len() {
                            return Err(AcppError::Protocol("HTTP error body too large".into()));
                        }
                        error_body.extend_from_slice(&chunk);
                    }
                    let parsed: Value = serde_json::from_slice(&error_body).unwrap_or(Value::Null);
                    let message = parsed.pointer("/error/message").and_then(Value::as_str)
                        .map(safe_higgs_error).unwrap_or_else(|| format!("audiocpp_server returned HTTP {status}"));
                    return Err(AcppError::Server { status: status.as_u16(), kind: "server_error".into(), message });
                }
                let mut packet = Vec::<u8>::new();
                let mut line_start = 0usize;
                let mut done = SpeechDone::default();
                let mut finished = false;
                while let Some(chunk) = response.chunk().await.map_err(|e| if e.is_timeout() {
                    AcppError::Stalled { secs: req.stall.as_secs() }
                } else { AcppError::Io(format!("audiocpp_server stream: {e}")) })? {
                    for part in chunk.split_inclusive(|&byte| byte == b'\n') {
                        if part.len() > MAX_EVENT - packet.len() {
                            return Err(AcppError::Protocol(format!("speech event exceeds {MAX_EVENT} bytes")));
                        }
                        packet.extend_from_slice(part);
                        if !part.ends_with(b"\n") { continue; }
                        if !packet[line_start..].iter().all(|byte| matches!(*byte, b'\r' | b'\n')) {
                            line_start = packet.len();
                            continue;
                        }
                        if let Some(event) = next_event(&mut packet.as_slice())
                            .map_err(|e| AcppError::Io(format!("audiocpp_server stream: {e}")))? {
                            if speech_event(event, &mut done, &mut finished, cancel, on_delta, true)? { return Ok(done); }
                        }
                        packet.clear();
                        line_start = 0;
                    }
                }
                if !packet.is_empty() {
                    if let Some(event) = next_event(&mut packet.as_slice())
                        .map_err(|e| AcppError::Io(format!("audiocpp_server stream: {e}")))? {
                        if speech_event(event, &mut done, &mut finished, cancel, on_delta, true)? { return Ok(done); }
                    }
                }
                Err(AcppError::Protocol("the stream broke off before [DONE]".into()))
            };
            let stop = async {
                loop {
                    if cancel.load(Ordering::Acquire) { return; }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            };
            tokio::select! {
                biased;
                _ = stop => Err(AcppError::Cancelled),
                result = receive => if cancel.load(Ordering::Acquire) { Err(AcppError::Cancelled) } else { result },
            }
        })
    }

    fn send_speech(
        http: &reqwest::blocking::Client,
        base: &str,
        model: Option<&crate::ModelEntry>,
        req: &SpeechRequest,
        cancel: &AtomicBool,
        on_delta: &mut dyn FnMut(&[f32]) -> Flow,
    ) -> Result<SpeechDone, AcppError> {
        if model.is_some_and(|m| m.family == "higgs_audio_tts") {
            return Self::send_higgs(base, req, cancel, on_delta);
        }
        let mat = model.is_some_and(|m| m.family == crate::mat_tts_v3::FAMILY);
        if mat {
            if cancel.load(Ordering::Relaxed) {
                return Err(AcppError::Cancelled);
            }
            req.validate_mat_tts_v3()?;
        }
        let resp = http
            .post(format!("{base}/v1/audio/speech"))
            .header("Accept", "text/event-stream")
            .timeout(req.stall)
            .json(&Self::speech_body(req))
            .send()
            .map_err(|e| if e.is_timeout() { AcppError::Stalled { secs: req.stall.as_secs() } } else { AcppError::Io(format!("audiocpp_server speech: {e}")) })?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(server_error(status.as_u16(), &text));
        }
        let mut reader = BufReader::with_capacity(1 << 16, resp);
        let done = read_stream(&mut reader, req.stall, cancel, on_delta)?;
        if mat && done.samples == 0 {
            return Err(AcppError::Protocol("empty Mat-TTS speech".into()));
        }
        Ok(done)
    }

    /// Speaks a whole phrase: the deltas put together.
    pub fn speech(&self, req: &SpeechRequest, cancel: &AtomicBool) -> Result<Speech, AcppError> {
        let sample_rate = self.speech_rate(&req.model)?;
        let mut samples = Vec::new();
        self.speech_stream(req, cancel, &mut |d| {
            samples.extend_from_slice(d);
            Flow::Continue
        })?;
        Ok(Speech { samples, sample_rate })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accept_bounded(listener: &std::net::TcpListener) -> std::net::TcpStream {
        listener.set_nonblocking(true).unwrap();
        let limit = std::time::Instant::now() + Duration::from_secs(4);
        loop {
            match listener.accept() {
                Ok((socket, _)) => {
                    // Windows may carry the listener's nonblocking mode to the accepted socket.
                    socket.set_nonblocking(false).unwrap();
                    socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                    socket.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
                    return socket;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < limit =>
                    std::thread::sleep(Duration::from_millis(5)),
                Err(e) => panic!("listener: {e}"),
            }
        }
    }

    fn delta(samples: &[i16]) -> String {
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        format!("data: {{\"type\":\"speech.audio.delta\",\"audio\":\"{}\"}}\n\n", base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    #[test]
    fn mat3_dub_http_timeout_cancel_and_retry_without_voice_or_context() {
        use std::io::{BufRead, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let http = Server::http_client().unwrap();
        let entry = crate::ModelEntry::mat_tts_v3("mat", "package".as_ref(), "1234abcd").unwrap();
        let cancel = AtomicBool::new(true);
        let send = |req: &SpeechRequest, flow| {
            Server::send_speech(&http, &base, Some(&entry), req, &cancel, &mut |_| flow)
        };
        let mut seed = SpeechRequest::mat_tts_v3("mat", "За+мок.", 7, None, Duration::from_millis(100)).unwrap();
        assert!(matches!(send(&seed, Flow::Continue), Err(AcppError::Cancelled)));
        cancel.store(false, Ordering::Relaxed);
        assert!(matches!(send(&seed, Flow::Continue), Err(AcppError::Stalled { .. })));
        drop(listener);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let send = |req: &SpeechRequest, flow| {
            Server::send_speech(&http, &base, Some(&entry), req, &cancel, &mut |_| flow)
        };

        let peer = std::thread::spawn(move || {
            for clone in [true, false] {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&socket);
                let mut headers = reader.by_ref().lines();
                assert_eq!(headers.next().unwrap().unwrap(), "POST /v1/audio/speech HTTP/1.1");
                let mut length = None;
                for line in headers {
                    let line = line.unwrap().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(n) = line.strip_prefix("content-length: ") {
                        length = Some(n.parse::<usize>().unwrap());
                    }
                }
                let mut bytes = vec![0; length.unwrap()];
                reader.read_exact(&mut bytes).unwrap();
                let mut expected = json!({"model":"mat","input":"За+мок.","language":"ru",
                    "options":{"seed":7},"response_format":"pcm","stream_format":"sse"});
                if clone {
                    expected["voice_ref"] = json!({"type":"path","path":"voice.wav"});
                    expected["options"]["prev_text"] = json!("Вчера.");
                }
                assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
                let body = format!("{}data: {{\"type\":\"speech.audio.done\"}}\n\ndata: [DONE]\n\n", delta(&[1, -1]));
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        seed.stall = Duration::from_secs(3);
        let mut voice = SpeechRequest::mat_tts_v3("mat", "За+мок.", 7, Some(VoiceRef::Path("voice.wav".into())), seed.stall).unwrap();
        voice.options.insert("prev_text".into(), json!("Вчера."));
        assert!(matches!(send(&voice, Flow::Stop), Err(AcppError::Cancelled)));
        assert_eq!(send(&seed, Flow::Continue).unwrap().samples, 2);
        peer.join().unwrap();
    }

    #[test]
    fn higgs_cancel_closes_stalled_headers_and_partial_event_before_next_request() {
        use std::io::{BufRead, Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::{mpsc, Arc};

        fn read_request(socket: &TcpStream) {
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /v1/audio/speech "));
            let mut length = 0;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" { break; }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length]; reader.read_exact(&mut body).unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["model"], "higgs");
        }
        for partial in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let (ready, waiting) = mpsc::channel();
            let peer = std::thread::spawn(move || {
                let mut first = accept_bounded(&listener);
                first.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                read_request(&first);
                if partial {
                    write!(first, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 9000\r\n\r\ndata: {{\"type\":\"speech.audio.delta\",\"audio\":\"").unwrap();
                    first.flush().unwrap();
                }
                ready.send(()).unwrap();
                match first.read(&mut [0]) {
                    Ok(0) => {},
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {},
                    result => panic!("cancel did not close the socket: {result:?}"),
                }
                drop(first);
                let mut second = accept_bounded(&listener);
                read_request(&second);
                let body = format!("{}data: {{\"type\":\"speech.audio.done\",\"timing\":{{\"ttft_ms\":12.5}}}}\n\ndata: [DONE]\n\n", delta(&[1, -1]));
                write!(second, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            });
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancel = cancelled.clone();
            let worker_base = base.clone();
            let (finished, result) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let http = Server::http_client().unwrap();
                let entry = crate::ModelEntry::higgs_tts("higgs", "fixture.gguf".as_ref());
                let req = SpeechRequest { model: "higgs".into(), input: "test".into(), voice_ref: None,
                    reference_text: None, language: None, options: Map::new(), stall: Duration::from_secs(8) };
                finished.send(Server::send_speech(&http, &worker_base, Some(&entry), &req, &worker_cancel,
                    &mut |_| panic!("incomplete event must not publish audio"))).unwrap();
            });
            waiting.recv_timeout(Duration::from_secs(3)).unwrap();
            cancelled.store(true, Ordering::Release);
            assert!(matches!(result.recv_timeout(Duration::from_secs(3)).unwrap(), Err(AcppError::Cancelled)));
            worker.join().unwrap();
            let http = Server::http_client().unwrap();
            let entry = crate::ModelEntry::higgs_tts("higgs", "fixture.gguf".as_ref());
            let req = SpeechRequest { model: "higgs".into(), input: "test".into(), voice_ref: None,
                reference_text: None, language: None, options: Map::new(), stall: Duration::from_secs(4) };
            let mut samples = Vec::new();
            let done = Server::send_speech(&http, &base, Some(&entry), &req, &AtomicBool::new(false),
                &mut |delta| { samples.extend_from_slice(delta); Flow::Continue }).unwrap();
            assert_eq!(done.samples, 2);
            assert_eq!(done.ttft_ms, Some(12.5));
            assert_eq!(samples.len(), 2);
            peer.join().unwrap();
        }
    }

    #[test]
    fn speech_event_does_not_echo_unknown_payload_and_higgs_keeps_safe_diagnostics() {
        let secret = "synthetic voice text that must not be echoed";
        let mut done = SpeechDone::default();
        let mut finished = false;
        let stop = AtomicBool::new(false);
        let mut sink = |_: &[f32]| Flow::Continue;
        let bad = speech_event(Event::Data(format!("{{{secret}")), &mut done, &mut finished, &stop, &mut sink, true).unwrap_err();
        assert!(!bad.to_string().contains(secret));
        let event = |message| Event::Data(json!({"type":"error","error":{"message":message}}).to_string());
        let unknown = speech_event(event(secret), &mut done, &mut finished, &stop, &mut sink, true).unwrap_err();
        assert!(!unknown.to_string().contains(secret));
        let cap = speech_event(event("max_tokens reached before EOC"), &mut done, &mut finished, &stop, &mut sink, true).unwrap_err();
        assert!(matches!(cap, AcppError::Server { ref message, .. } if message == "max_tokens"));
    }

    #[test]
    fn higgs_rejects_oversized_unterminated_sse_without_echoing_it() {
        use std::{io::Write, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let peer = std::thread::spawn(move || {
            let mut socket = accept_bounded(&listener);
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = BufReader::new(&socket);
            use std::io::{BufRead, Read};
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() { break; }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut request = vec![0; length]; reader.read_exact(&mut request).unwrap();
            drop(reader);
            let body = vec![b'x'; 1024 * 1024 + 1];
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
            let _ = socket.write_all(&body);
        });
        let http = Server::http_client().unwrap();
        let entry = crate::ModelEntry::higgs_tts("higgs", "fixture.gguf".as_ref());
        let req = SpeechRequest { model: "higgs".into(), input: "test".into(), voice_ref: None,
            reference_text: None, language: None, options: Map::new(), stall: Duration::from_secs(4) };
        let result = Server::send_speech(&http, &base, Some(&entry), &req, &AtomicBool::new(false), &mut |_| Flow::Continue);
        assert!(matches!(result, Err(AcppError::Protocol(ref e)) if e.contains("speech event exceeds")));
        peer.join().unwrap();
    }

    #[test]
    fn higgs_http_errors_are_bounded_and_do_not_echo_the_response() {
        use std::{io::{BufRead, Read, Write}, net::TcpListener};
        for oversized in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let peer = std::thread::spawn(move || {
                let mut socket = accept_bounded(&listener);
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&socket);
                let mut length = 0;
                loop {
                    let mut line = String::new(); reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() { break; }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut request = vec![0; length]; reader.read_exact(&mut request).unwrap();
                drop(reader);
                let body = if oversized { "x".repeat(8193) } else {
                    r#"{"error":{"message":"synthetic private voice text"}}"#.to_string()
                };
                write!(socket, "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            });
            let http = Server::http_client().unwrap();
            let entry = crate::ModelEntry::higgs_tts("higgs", "fixture.gguf".as_ref());
            let req = SpeechRequest { model: "higgs".into(), input: "test".into(), voice_ref: None,
                reference_text: None, language: None, options: Map::new(), stall: Duration::from_secs(4) };
            let error = Server::send_speech(&http, &base, Some(&entry), &req, &AtomicBool::new(false), &mut |_| Flow::Continue).unwrap_err();
            assert!(!error.to_string().contains("synthetic private voice text"));
            if oversized { assert!(matches!(error, AcppError::Protocol(ref e) if e.contains("too large"))); }
            else { assert!(matches!(error, AcppError::Server { status: 400, .. })); }
            peer.join().unwrap();
        }
    }

    #[test]
    fn deltas_come_in_order_and_done_ends_the_phrase() {
        let text = format!("{}{}data: {{\"type\":\"speech.audio.done\",\"timing\":{{\"ttft_ms\":12.5}}}}\n\ndata: [DONE]\n\n", delta(&[0, 16384]), delta(&[-16384]));
        let mut got = Vec::new();
        let done = read_stream(&mut text.as_bytes(), Duration::from_secs(1), &AtomicBool::new(false), &mut |d| {
            got.extend_from_slice(d);
            Flow::Continue
        })
        .unwrap();
        assert_eq!(got, vec![0.0, 0.5, -0.5]);
        assert_eq!((done.samples, done.ttft_ms), (3, Some(12.5)));
    }

    #[test]
    fn a_stop_an_error_event_and_a_broken_stream_are_errors() {
        let text = format!("{}{}", delta(&[1]), delta(&[2]));
        let mut n = 0;
        let r = read_stream(&mut text.as_bytes(), Duration::from_secs(1), &AtomicBool::new(false), &mut |_| {
            n += 1;
            Flow::Stop
        });
        assert!(matches!(r, Err(AcppError::Cancelled)) && n == 1, "a stop reads no further");
        let err = "data: {\"type\":\"error\",\"error\":{\"message\":\"max_tokens reached before EOC\"}}\n\n";
        match read_stream(&mut err.as_bytes(), Duration::from_secs(1), &AtomicBool::new(false), &mut |_| Flow::Continue) {
            Err(AcppError::Server { message, .. }) => assert_eq!(message, "max_tokens reached before EOC"),
            other => panic!("{other:?}"),
        }
        let cut = delta(&[1]);
        assert!(matches!(read_stream(&mut cut.as_bytes(), Duration::from_secs(1), &AtomicBool::new(false), &mut |_| Flow::Continue), Err(AcppError::Protocol(_))));
    }

    #[test]
    fn the_server_error_body_is_read() {
        match server_error(400, r#"{"error":{"message":"unknown option ras_win_len","type":"invalid_request_error"}}"#) {
            AcppError::Server { status, kind, message } => assert_eq!((status, kind.as_str(), message.as_str()), (400, "invalid_request_error", "unknown option ras_win_len")),
            other => panic!("{other:?}"),
        }
    }
}
