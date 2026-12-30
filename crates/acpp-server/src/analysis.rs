//! Blocking audio.cpp multipart analysis on the studio's engine threads.

use crate::{language, AcppError, Mode, Server, ServerConfig};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

mod sava;
pub use sava::{SavaFrames, SavaStream};

const HOP: usize = 512;
const LABELS: &str = "ab af am ar as az ba be bg bn bo br bs ca ceb cs cy da de el en eo es et eu fa fi fo fr gl gn gu gv ha haw hi hr ht hu hy ia id is it iw ja jw ka kk km kn ko la lb ln lo lt lv mg mi mk ml mn mr ms mt my ne nl nn no oc pa pl ps pt ro ru sa sco sd si sk sl sn so sq sr su sv sw ta te tg th tk tl tr tt uk ur uz vi war yi yo zh";
static NEXT: AtomicU64 = AtomicU64::new(1);

fn check(cancel: &AtomicBool) -> Result<(), AcppError> {
    if cancel.load(Ordering::SeqCst) {
        return Err(AcppError::Cancelled);
    }
    Ok(())
}

fn check_model(config: &ServerConfig, model: &str, family: &str, task: &str, mode: Mode) -> Result<(), AcppError> {
    let mut entries = config.models.iter().filter(|entry| entry.id == model);
    let entry = entries.next().ok_or_else(|| AcppError::Protocol("unsupported_model".into()))?;
    if model.trim().is_empty() || entries.next().is_some() || entry.family != family || entry.task != task || entry.mode != mode {
        return Err(AcppError::Protocol(format!("expected a unique {family} model: {model}")));
    }
    Ok(())
}

fn multipart(fields: &[(&str, &str)], pcm: &[f32], cancel: &AtomicBool) -> Result<(String, Vec<u8>), AcppError> {
    let invalid = |why: &str| AcppError::Input { path: "PCM".into(), why: why.into() };
    let size = u32::try_from(pcm.len()).ok().and_then(|n| n.checked_mul(4))
        .filter(|size| *size <= u32::MAX - 36).ok_or_else(|| invalid("WAV chunk too long"))?;
    let mut body = Vec::with_capacity(size as usize + 1024);
    let boundary = format!("acpp-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    for (name, value) in fields {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    if !pcm.is_empty() {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"chunk.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
        body.extend_from_slice(b"RIFF");
        body.extend_from_slice(&(36 + size).to_le_bytes());
        body.extend_from_slice(b"WAVEfmt \x10\0\0\0\x03\0\x01\0");
        body.extend_from_slice(&16000u32.to_le_bytes());
        body.extend_from_slice(&64000u32.to_le_bytes());
        body.extend_from_slice(b"\x04\0\x20\0data");
        body.extend_from_slice(&size.to_le_bytes());
        for chunk in pcm.chunks(4096) {
            check(cancel)?;
            for sample in chunk {
                if !sample.is_finite() {
                    return Err(invalid("non-finite sample"));
                }
                body.extend_from_slice(&sample.to_le_bytes());
            }
        }
        body.extend_from_slice(b"\r\n");
    }
    let marker = format!("--{boundary}");
    if body.split(|b| *b == b'\n').filter(|line| line.starts_with(marker.as_bytes())).count()
        != fields.len() + usize::from(!pcm.is_empty())
    {
        return Err(invalid("multipart boundary collision"));
    }
    body.extend_from_slice(format!("{marker}--\r\n").as_bytes());
    Ok((boundary, body))
}

struct Analysis<'a> {
    base: &'a str,
    http: reqwest::Client,
    runtime: tokio::runtime::Runtime,
}

fn transport(error: reqwest::Error) -> AcppError {
    AcppError::Io(format!("audiocpp_server analysis: {error}"))
}

impl<'a> Analysis<'a> {
    fn new(base: &'a str) -> Result<Self, AcppError> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
            .map_err(|e| AcppError::Io(e.to_string()))?;
        let http = reqwest::Client::builder().no_proxy()
            .redirect(reqwest::redirect::Policy::none()).retry(reqwest::retry::never())
            .build().map_err(transport)?;
        Ok(Self { base, http, runtime })
    }

    fn post(&self, route: &str, form: (String, Vec<u8>), limit: usize, timeout: Duration, cancel: &AtomicBool) -> Result<Value, AcppError> {
        let (boundary, body) = form;
        let call = self.http.post(format!("{}/v1/audio/{route}", self.base))
            .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
            .timeout(timeout).body(body);
        let exchange = async {
            let mut response = call.send().await.map_err(transport)?;
            let status = response.status();
            let limit = if status.is_success() { limit } else { 8192 };
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(transport)? {
                check(cancel)?;
                if chunk.len() > limit - bytes.len() {
                    return Err(AcppError::Protocol(format!("{route}: oversized response")));
                }
                bytes.extend_from_slice(&chunk);
            }
            if !status.is_success() {
                return Err(crate::speech::server_error(status.as_u16(), &String::from_utf8_lossy(&bytes)));
            }
            let answer: Value = serde_json::from_slice(&bytes)
                .map_err(|e| AcppError::Protocol(format!("{route}: {e}")))?;
            if let Some(error) = answer.get("error") {
                return Err(AcppError::Protocol(format!("{route}: {error}")));
            }
            Ok(answer)
        };
        // Poll the same exchange, never replay a stateful chunk. Cancellation drops the socket future.
        self.runtime.block_on(async {
            let mut pending = std::pin::pin!(exchange);
            loop {
                check(cancel)?;
                if let Ok(result) = tokio::time::timeout(Duration::from_millis(25), pending.as_mut()).await {
                    check(cancel)?;
                    return result;
                }
            }
        })
    }

    fn language(&self, model: &str, pcm: &[f32], allowed: &[&str], cancel: &AtomicBool) -> Result<Vec<(String, f32)>, AcppError> {
        check(cancel)?;
        let head = language::language_head(pcm, language::LANGUAGE_ID_MIN_SAMPLES)?;
        let mut expected: HashSet<_> = LABELS.split_ascii_whitespace().collect();
        if !allowed.is_empty() {
            for code in allowed {
                if !expected.contains(code) {
                    return Err(AcppError::Language(format!("unknown VoxLingua107 code: {code}")));
                }
            }
            expected = allowed.iter().copied().collect();
        }
        let codes = serde_json::to_string(allowed).map_err(|e| AcppError::Protocol(e.to_string()))?;
        let form = multipart(&[("model", model), ("allowed", &codes)], head, cancel)?;
        let answer = self.post("language", form, 1024 + expected.len() * 128, Duration::from_secs(120), cancel)?;
        let items = answer["ranked"].as_array().ok_or_else(|| AcppError::Protocol("missing ranked".into()))?;
        let mut ranked = Vec::with_capacity(expected.len());
        let mut sum = 0.0;
        let mut previous = 1.0;
        for item in items {
            let code = item["language"].as_str().filter(|code| expected.remove(*code))
                .ok_or_else(|| AcppError::Protocol("missing, unexpected or repeated language".into()))?;
            let score = item["probability"].as_f64().filter(|p| (0.0..=previous).contains(p))
                .ok_or_else(|| AcppError::Protocol(format!("invalid probability for {code}")))?;
            previous = score;
            sum += score;
            ranked.push((code.to_owned(), score as f32));
        }
        language::validate_ranking(&ranked)?;
        if !expected.is_empty() || (sum - 1.0_f64).abs() > 0.0001 {
            return Err(AcppError::Protocol("incomplete or unnormalized language ranking".into()));
        }
        check(cancel)?;
        Ok(ranked)
    }
}

impl Server {
    pub fn detect_language(&self, model: &str, pcm: &[f32], allowed: &[&str], cancel: &AtomicBool) -> Result<Vec<(String, f32)>, AcppError> {
        check(cancel)?;
        check_model(self.config(), model, "voxlingua107", "cls", Mode::Offline)?;
        Analysis::new(&self.base)?.language(model, pcm, allowed, cancel)
    }

    pub fn vad_stream<'a>(&'a self, model: &str) -> Result<VadStream<'a>, AcppError> {
        check_model(self.config(), model, "silero_vad", "vad", Mode::Streaming)?;
        VadStream::new(&self.base, model)
    }
}

#[derive(Deserialize)]
struct Frames {
    sample_rate: usize,
    hop_samples: usize,
    start_sample: usize,
    valid_samples: usize,
    probabilities: Vec<f64>,
}

/// One recording. A flush, cancellation or failure ends the stream permanently.
pub struct VadStream<'a> {
    client: Analysis<'a>,
    model: String,
    id: String,
    active: bool,
    closed: bool,
    received: usize,
    represented: usize,
}

impl<'a> VadStream<'a> {
    fn new(base: &'a str, model: &str) -> Result<Self, AcppError> {
        Ok(Self {
            client: Analysis::new(base)?,
            model: model.to_owned(),
            id: format!("vad-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)),
            active: false,
            closed: false,
            received: 0,
            represented: 0,
        })
    }

    pub fn push(&mut self, pcm: &[f32], flush: bool, cancel: &AtomicBool) -> Result<Vec<f32>, AcppError> {
        if self.closed {
            return Err(AcppError::Protocol("VAD stream already closed".into()));
        }
        let result = self.send(pcm, flush, cancel);
        let result = check(cancel).and(result);
        if result.is_err() {
            self.abort();
        } else if flush {
            self.closed = true;
        }
        result
    }

    fn send(&mut self, pcm: &[f32], flush: bool, cancel: &AtomicBool) -> Result<Vec<f32>, AcppError> {
        check(cancel)?;
        if pcm.is_empty() && (!flush || !self.active) {
            return Ok(Vec::new());
        }
        let total = self.received.checked_add(pcm.len())
            .ok_or_else(|| AcppError::Protocol("VAD recording too long".into()))?;
        let pending = total - self.represented;
        let valid = if flush { pending } else { pending - pending % HOP };
        let count = valid.div_ceil(HOP);
        let mut fields = vec![("model", self.model.as_str()), ("stream_id", self.id.as_str())];
        if !self.active {
            fields.push(("reset", "true"));
        }
        if flush {
            fields.push(("flush", "true"));
        }
        let form = multipart(&fields, pcm, cancel)?;
        self.active = true;
        let answer = self.client.post("vad", form, 1024 + count * 32, Duration::from_secs(120), cancel)?;
        let frames: Frames = serde_json::from_value(answer)
            .map_err(|e| AcppError::Protocol(format!("VAD: {e}")))?;
        if frames.sample_rate != 16000 || frames.hop_samples != HOP || frames.start_sample != self.represented
            || frames.valid_samples != valid || frames.probabilities.len() != count
            || frames.probabilities.iter().any(|p| !(0.0..=1.0).contains(p))
        {
            return Err(AcppError::Protocol(format!("invalid VAD frames at sample {}, expected {valid} samples", self.represented)));
        }
        self.received = total;
        self.represented += valid;
        Ok(frames.probabilities.into_iter().map(|p| p as f32).collect())
    }

    fn abort(&mut self) {
        if self.closed || !self.active {
            self.closed = true;
            return;
        }
        self.closed = true;
        let fields = [("model", self.model.as_str()), ("stream_id", self.id.as_str()), ("cancel", "true")];
        let stop = AtomicBool::new(false);
        let result = multipart(&fields, &[], &stop)
            .and_then(|form| self.client.post("vad", form, 1024, Duration::from_millis(500), &stop));
        match result {
            Ok(value) if value["cancelled"] == true => {}
            Ok(value) => eprintln!("VAD cancellation not acknowledged: {value}"),
            Err(error) => eprintln!("VAD cancellation failed: {error}"),
        }
    }
}

impl Drop for VadStream<'_> {
    fn drop(&mut self) {
        self.abort();
    }
}

#[cfg(test)]
mod tests;
