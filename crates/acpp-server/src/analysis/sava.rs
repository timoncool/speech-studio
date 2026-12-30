use super::{check, check_model, multipart, AcppError, Analysis, Mode, Server, ServerConfig, NEXT};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const HOP: u64 = 640;
const LOOKAHEAD: u64 = 3;
const MODEL: &str = "sava";

/// Absolute 40 ms indices. Speech is delivered late but already indexed to the source.
#[derive(Debug, PartialEq)]
pub struct SavaFrames {
    pub first_frame: u64,
    pub speech_first_frame: u64,
    pub turn: Vec<f32>,
    pub speech: Vec<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    schema: String,
    sample_rate: u64,
    hop_samples: u64,
    speech_lookahead_frames: u64,
    input_samples: u64,
    first_frame: u64,
    speech_first_frame: u64,
    turn: Vec<f64>,
    speech: Vec<f64>,
    probability: f64,
    complete: bool,
}

/// One 16 kHz mono recording. Flush, cancellation and errors are terminal.
pub struct SavaStream<'a> {
    client: Analysis<'a>,
    id: String,
    active: bool,
    closed: bool,
    samples: u64,
    last_turn: f64,
}

impl Server {
    pub fn sava_stream(&self, model: &str) -> Result<SavaStream<'_>, AcppError> {
        SavaStream::new(&self.base, self.config(), model)
    }
}

impl<'a> SavaStream<'a> {
    pub(super) fn new(base: &'a str, config: &ServerConfig, model: &str) -> Result<Self, AcppError> {
        if model != MODEL {
            return Err(AcppError::Protocol("unsupported SAVA model id".into()));
        }
        check_model(config, model, MODEL, "turn", Mode::Streaming)?;
        Ok(Self {
            client: Analysis::new(base)?,
            id: format!("sava-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)),
            active: false,
            closed: false,
            samples: 0,
            last_turn: 0.0,
        })
    }

    pub fn push(&mut self, pcm: &[f32], flush: bool, cancel: &AtomicBool) -> Result<SavaFrames, AcppError> {
        if self.closed {
            return Err(AcppError::Protocol("SAVA stream already closed".into()));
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

    fn send(&mut self, pcm: &[f32], flush: bool, cancel: &AtomicBool) -> Result<SavaFrames, AcppError> {
        check(cancel)?;
        let first_frame = self.samples / HOP;
        let speech_first_frame = first_frame.saturating_sub(LOOKAHEAD);
        if pcm.is_empty() && (!flush || !self.active) {
            return Ok(SavaFrames { first_frame, speech_first_frame, turn: Vec::new(), speech: Vec::new() });
        }
        let total = self.samples.checked_add(pcm.len() as u64)
            .ok_or_else(|| AcppError::Protocol("SAVA recording too long".into()))?;
        let turn_end = if flush { total.div_ceil(HOP) } else { total / HOP };
        let speech_end = if flush { turn_end } else { turn_end.saturating_sub(LOOKAHEAD) };
        let turns = turn_end - first_frame;
        let speeches = speech_end - speech_first_frame;
        let mut fields = vec![("model", MODEL), ("stream_id", self.id.as_str())];
        if !self.active {
            fields.push(("reset", "true"));
        }
        if flush {
            fields.push(("flush", "true"));
        }
        let form = multipart(&fields, pcm, cancel)?;
        self.active = true;
        let limit = 1024 + (turns + speeches) as usize * 32;
        let answer = self.client.post("vad", form, limit, Duration::from_secs(120), cancel)?;
        let reply: Reply = serde_json::from_value(answer)
            .map_err(|e| AcppError::Protocol(format!("SAVA: {e}")))?;
        let last_turn = reply.turn.last().copied().unwrap_or(self.last_turn);
        if reply.schema != "sava.v1" || reply.sample_rate != 16000 || reply.hop_samples != HOP
            || reply.speech_lookahead_frames != LOOKAHEAD || reply.input_samples != total
            || reply.first_frame != first_frame || reply.speech_first_frame != speech_first_frame
            || reply.turn.len() as u64 != turns || reply.speech.len() as u64 != speeches
            || reply.turn.iter().chain(&reply.speech).any(|p| !(0.0..=1.0).contains(p))
            || reply.probability != last_turn || reply.complete != (turn_end > 0 && last_turn > 0.5)
        {
            return Err(AcppError::Protocol(format!("invalid SAVA reply at sample {total}")));
        }
        self.samples = total;
        self.last_turn = last_turn;
        Ok(SavaFrames {
            first_frame,
            speech_first_frame,
            turn: reply.turn.into_iter().map(|p| p as f32).collect(),
            speech: reply.speech.into_iter().map(|p| p as f32).collect(),
        })
    }

    fn abort(&mut self) {
        if self.closed || !self.active {
            self.closed = true;
            return;
        }
        self.closed = true;
        let fields = [("model", MODEL), ("stream_id", self.id.as_str()), ("cancel", "true")];
        let stop = AtomicBool::new(false);
        let result = multipart(&fields, &[], &stop)
            .and_then(|form| self.client.post("vad", form, 1024, Duration::from_millis(500), &stop));
        match result {
            Ok(value) if value["cancelled"] == true => {}
            Ok(_) => eprintln!("SAVA cancellation not acknowledged"),
            Err(error) => eprintln!("SAVA cancellation failed: {error}"),
        }
    }
}

impl Drop for SavaStream<'_> {
    fn drop(&mut self) {
        self.abort();
    }
}
