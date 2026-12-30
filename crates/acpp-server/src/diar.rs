//! Diarization through `POST /v1/audio/transcriptions/details`: a diarization model answers no text, only
//! `speaker_turns` in samples, which are turned into seconds by the answer's rate.

use crate::asr::check_16k_mono;
use crate::speech::json_or_error;
use crate::sse::{next_event, Event};
use crate::{AcppError, Server};
use serde_json::{json, Value};
use std::path::Path;

/// One speaker's stretch of the recording; speakers are numbered in the order they first speak.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeakerTurn {
    pub start: f64,
    pub end: f64,
    pub speaker: u32,
}

fn speaker_number(id: &str) -> Result<u32, AcppError> {
    let digits = id.strip_prefix("speaker_").unwrap_or(id);
    digits.parse::<u32>().ok().filter(|n| *n < 8 && digits.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| AcppError::Protocol(format!("a speaker turn has the speaker id {id:?}")))
}

pub(crate) fn parse_turns(v: &Value) -> Result<Vec<SpeakerTurn>, AcppError> {
    let items = match v.get("speaker_turns") {
        None if v["text"] == "" => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        _ => return Err(AcppError::Protocol("invalid speaker_turns".into())),
    };
    let rate = v
        .get("sample_rate")
        .and_then(Value::as_u64)
        .map(|r| r as f64)
        .filter(|r| *r > 0.0)
        .ok_or_else(|| AcppError::Protocol("the answer has speaker_turns but no sample_rate".into()))?;
    let mut turns = items
        .iter()
        .map(|t| {
            let at = |k: &str| t.get(k).and_then(Value::as_u64).ok_or_else(|| AcppError::Protocol(format!("speaker_turns: invalid {k}")));
            let id = t.get("speaker_id").and_then(Value::as_str).ok_or_else(|| AcppError::Protocol("speaker_turns: an item without speaker_id".into()))?;
            let (start, end) = (at("start_sample")? as f64 / rate, at("end_sample")? as f64 / rate);
            if start >= end || t.get("confidence").is_some_and(|p| !p.as_f64().is_some_and(|p| (0.0..=1.0).contains(&p))) {
                return Err(AcppError::Protocol("invalid speaker interval or confidence".into()));
            }
            Ok(SpeakerTurn { start, end, speaker: speaker_number(id)? })
        })
        .collect::<Result<Vec<_>, AcppError>>()?;
    turns.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut ends = [0.0; 8];
    for turn in &turns {
        let previous = &mut ends[turn.speaker as usize];
        if turn.start < *previous {
            return Err(AcppError::Protocol("overlapping turns for one speaker".into()));
        }
        *previous = turn.end;
    }
    Ok(turns)
}

impl SpeakerTurn {
    pub fn read_sse(mut reader: impl std::io::BufRead, model: &str) -> Result<Vec<Self>, AcppError> {
        let mut snapshot = None;
        let mut rate = None;
        loop {
            let data = match next_event(&mut reader).map_err(|e| AcppError::Io(e.to_string()))? {
                Some(Event::Data(data)) => data,
                Some(Event::Done) => break,
                None => return Err(AcppError::Protocol("diarization SSE interrupted".into())),
            };
            let event: Value = serde_json::from_str(&data).map_err(|e| AcppError::Protocol(e.to_string()))?;
            if !event.is_object() || event["type"] == "error" || event.get("error").is_some() {
                return Err(AcppError::Protocol(format!("diarization SSE: {event}")));
            }
            if event.get("model").is_some_and(|id| id != model) {
                return Err(AcppError::Protocol("diarization SSE model changed".into()));
            }
            if event.get("speaker_turns").is_some() {
                let turns = parse_turns(&event)?;
                let current = event["sample_rate"].as_u64();
                if rate.is_some() && rate != current {
                    return Err(AcppError::Protocol("diarization SSE rate changed".into()));
                }
                rate = current;
                // Each snapshot replaces earlier boundaries, including corrections in overlaps.
                snapshot = Some(turns);
            }
        }
        snapshot.ok_or_else(|| AcppError::Protocol("diarization SSE without speaker_turns".into()))
    }
}

impl Server {
    /// The speaker turns of a 16 kHz mono WAV on this computer.
    pub fn diarize(&self, model: &str, wav: &Path) -> Result<Vec<SpeakerTurn>, AcppError> {
        self.diarize_with_threshold(model, wav, None)
    }

    /// The speech probability cutoff is per recording, never a sticky session default.
    pub fn diarize_with_threshold(
        &self, model: &str, wav: &Path, threshold: Option<f64>,
    ) -> Result<Vec<SpeakerTurn>, AcppError> {
        check_16k_mono(wav)?;
        let mut body = json!({ "model": model, "audio": wav.to_string_lossy() });
        if let Some(threshold) = threshold {
            if !(0.0..=1.0).contains(&threshold) {
                return Err(AcppError::Input { path: wav.display().to_string(), why: "speaker_threshold out of range".into() });
            }
            body["options"] = json!({"speaker_threshold":threshold});
        }
        let resp = self
            .http
            .post(format!("{}/v1/audio/transcriptions/details", self.base))
            .header("Accept", "text/event-stream, application/json")
            .json(&body)
            .send()
            .map_err(|e| AcppError::Io(format!("audiocpp_server diarization: {e}")))?;
        let turns = if resp.status().is_success() && resp.headers().get("content-type")
            .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"))
        {
            SpeakerTurn::read_sse(std::io::BufReader::new(resp), model)?
        } else {
            let answer = json_or_error(resp)?;
            if let Some(error) = answer.get("error") {
                return Err(AcppError::Protocol(format!("diarization: {error}")));
            }
            if answer.get("model").is_some_and(|id| id != model) {
                return Err(AcppError::Protocol("diarization model changed".into()));
            }
            parse_turns(&answer)?
        };
        let reader = hound::WavReader::open(wav)
            .map_err(|e| AcppError::Input { path: wav.display().to_string(), why: e.to_string() })?;
        if turns.iter().any(|t| t.end > f64::from(reader.duration()) / 16_000.0) {
            return Err(AcppError::Protocol("speaker turn beyond recording".into()));
        }
        Ok(turns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_in_samples_become_seconds_with_numbered_speakers() {
        let v: Value = serde_json::from_str(
            r#"{"text":"","speaker_turns":[{"start_sample":160,"end_sample":179840,"speaker_id":"speaker_0","confidence":0.99},
                {"start_sample":203200,"end_sample":219040,"speaker_id":"speaker_1","confidence":0.98}],"sample_rate":16000,"timing":{"wall_ms":1.0}}"#,
        )
        .unwrap();
        let turns = parse_turns(&v).unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0], SpeakerTurn { start: 0.01, end: 11.24, speaker: 0 });
        assert_eq!(turns[1].speaker, 1);
    }

    #[test]
    fn silence_is_no_turns_and_a_turn_without_a_rate_is_refused() {
        let silent: Value = serde_json::from_str(r#"{"text":"","timing":{"wall_ms":1.0}}"#).unwrap();
        assert!(parse_turns(&silent).unwrap().is_empty());
        let no_rate: Value = serde_json::from_str(r#"{"text":"","speaker_turns":[{"start_sample":1,"end_sample":2,"speaker_id":"speaker_0"}]}"#).unwrap();
        assert!(matches!(parse_turns(&no_rate), Err(AcppError::Protocol(_))));
    }
}
