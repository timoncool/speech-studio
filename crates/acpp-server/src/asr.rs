//! Recognition through `POST /v1/audio/transcriptions/details`: the JSON route with a WAV on this computer, so a long
//! recording is not sent over the socket. Spans come in samples and are turned into seconds by the answer's rate.

use crate::{AcppError, Server};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What to recognise. The WAV must be 16 kHz mono: a server built without SOXR does not resample, and the studios
/// make such a WAV for recognition anyway.
#[derive(Clone, Debug)]
pub struct TranscribeRequest {
    pub model: String,
    pub wav: PathBuf,
    /// A Whisper language code; `None` for a model that finds the language itself (Parakeet).
    pub language: Option<String>,
    /// Words and spellings to expect (the model's context text).
    pub prompt: Option<String>,
    pub options: Map<String, Value>,
    /// The longest wait for the answer, which comes after the whole recording is recognised.
    pub within: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub confidence: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptSpan {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub confidence: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NativeVad {
    pub sample_rate: u32,
    pub hop_samples: u32,
    pub start_sample: u64,
    pub valid_samples: u64,
    pub probabilities: Vec<f32>,
}

impl NativeVad {
    pub(crate) fn parse(v: &Value, expected_start: u64) -> Result<Self, AcppError> {
        let number = |key: &str| v.get(key).and_then(Value::as_u64)
            .ok_or_else(|| AcppError::Protocol(format!("invalid native_vad.{key}")));
        let start_sample = number("start_sample")?;
        let valid_samples = number("valid_samples")?;
        if number("sample_rate")? != 16_000 || number("hop_samples")? != 1280 ||
            start_sample != expected_start || start_sample % 1280 != 0 ||
            start_sample.checked_add(valid_samples).is_none() {
            return Err(AcppError::Protocol("invalid native_vad rate, hop or sample range".into()));
        }
        let values = v.get("probabilities").and_then(Value::as_array)
            .ok_or_else(|| AcppError::Protocol("missing native_vad probabilities".into()))?;
        if values.len() as u64 != (valid_samples / 160).div_ceil(8) {
            return Err(AcppError::Protocol("invalid native_vad probability count".into()));
        }
        let probabilities = values.iter().map(|p| {
            p.as_f64().filter(|x| (0.0..=1.0).contains(x)).map(|x| x as f32)
                .ok_or_else(|| AcppError::Protocol("invalid native_vad probability".into()))
        }).collect::<Result<_, _>>()?;
        Ok(Self { sample_rate: 16_000, hop_samples: 1280, start_sample, valid_samples, probabilities })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Transcript {
    pub text: String,
    pub language: Option<String>,
    pub words: Vec<TranscriptWord>,
    pub segments: Vec<TranscriptSpan>,
    pub native_vad: Option<NativeVad>,
}

pub(crate) fn check_16k_mono(wav: &Path) -> Result<(), AcppError> {
    wav_samples(wav).map(|_| ())
}

fn wav_samples(wav: &Path) -> Result<u64, AcppError> {
    let reader = hound::WavReader::open(wav).map_err(|e| AcppError::Input { path: wav.display().to_string(), why: e.to_string() })?;
    let spec = reader.spec();
    if spec.sample_rate != 16_000 || spec.channels != 1 {
        return Err(AcppError::Input {
            path: wav.display().to_string(),
            why: format!("recognition takes 16 kHz mono, this is {} Hz with {} channels", spec.sample_rate, spec.channels),
        });
    }
    Ok(reader.duration().into())
}

fn parse_spans(v: &Value, key: &str) -> Result<Vec<TranscriptSpan>, AcppError> {
    let items = v.get(key).and_then(Value::as_array)
        .ok_or_else(|| AcppError::Protocol(format!("invalid {key} array")))?;
    if v.get("sample_rate").and_then(Value::as_u64) != Some(16_000) {
        return Err(AcppError::Protocol(format!("invalid {key} sample_rate")));
    }
    items.iter().map(|w| {
        let at = |k: &str| w.get(k).and_then(Value::as_u64)
            .ok_or_else(|| AcppError::Protocol(format!("{key}: invalid {k}")));
        let start = at("start_sample")?;
        let end = at("end_sample")?;
        if end < start {
            return Err(AcppError::Protocol(format!("{key}: reversed sample range")));
        }
        let text = match w.get("word").or_else(|| w.get("text")) {
            None if key == "segments" => String::new(),
            value => value.and_then(Value::as_str)
                .ok_or_else(|| AcppError::Protocol(format!("{key}: invalid text")))?.to_owned(),
        };
        let confidence = match w.get("confidence") {
            None => 0.0,
            Some(c) => c.as_f64().filter(|x| (0.0..=1.0).contains(x))
                .ok_or_else(|| AcppError::Protocol(format!("{key}: invalid confidence")))? as f32,
        };
        Ok(TranscriptSpan { text, start: start as f64 / 16_000.0, end: end as f64 / 16_000.0, confidence })
    }).collect()
}

pub(crate) fn parse_words(v: &Value) -> Result<Vec<TranscriptWord>, AcppError> {
    Ok(parse_spans(v, "words")?.into_iter().map(|span| TranscriptWord {
        text: span.text.trim().to_owned(), start: span.start, end: span.end, confidence: span.confidence,
    }).collect())
}

pub(crate) fn parse_transcript(v: &Value) -> Result<Transcript, AcppError> {
    let text = v.get("text").and_then(Value::as_str).ok_or_else(|| AcppError::Protocol("the transcript has no text".into()))?.to_string();
    if v.get("sample_rate").is_some_and(|rate| rate.as_u64() != Some(16_000)) {
        return Err(AcppError::Protocol("invalid transcript sample_rate".into()));
    }
    let mut words = if v.get("words").is_some() { parse_words(v)? } else { Vec::new() };
    words.retain(|w| !w.text.is_empty());
    let segments = if v.get("segments").is_some() { parse_spans(v, "segments")? } else { Vec::new() };
    let native_vad = v.get("native_vad").map(|vad| NativeVad::parse(vad, 0)).transpose()?;
    Ok(Transcript { text, language: v.get("language").and_then(Value::as_str).map(str::to_string), words, segments, native_vad })
}

impl Transcript {
    pub(crate) fn validate_audio(&self, required: bool, samples: u64) -> Result<(), AcppError> {
        let duration = samples as f64 / 16_000.0;
        if self.words.iter().any(|w| w.end > duration) || self.segments.iter().any(|s| s.end > duration) {
            return Err(AcppError::Protocol("transcript extends beyond input audio".into()));
        }
        match &self.native_vad {
            None if required => Err(AcppError::Protocol("Ultra transcript without native_vad".into())),
            Some(vad) if vad.valid_samples != samples => Err(AcppError::Protocol("native_vad length differs from audio".into())),
            _ => Ok(()),
        }
    }
}

// Do not copy arbitrary server diagnostics into UI or telemetry. Preserve
// actionable engine failures: CrisperWhisper's caller relies on this exact
// overflow classification to split the original request without losing audio.
pub(crate) fn recognition_error(status: u16, value: &Value) -> AcppError {
    let error = value.get("error").unwrap_or(value);
    let detail = error.get("message").and_then(Value::as_str).unwrap_or("");
    let lower = detail.to_ascii_lowercase();
    const OVERFLOW: &str = "CrisperWhisper invalid decoder prompt or token limit";
    let message = if detail.contains(OVERFLOW) {
        OVERFLOW
    } else if ["out of memory", "failed to allocate", "cudamalloc"].iter().any(|s| lower.contains(s)) {
        "recognition out of memory"
    } else if lower.contains(" backend requested but ") {
        "recognition backend requested but not available"
    } else if detail.contains("does not support explicit language selection") {
        "recognition model does not support explicit language selection"
    } else if detail.contains("parakeet_tdt.require_ultra") {
        "Parakeet Ultra checkpoint mismatch"
    } else {
        "transcription failed"
    };
    let kind = match error.get("type").and_then(Value::as_str) {
        Some(name @ ("invalid_request_error" | "server_error" | "model_not_found" | "busy")) => name,
        _ => "transcription",
    };
    AcppError::Server { status, kind: kind.into(), message: message.into() }
}

impl Server {
    pub fn transcribe_details(&self, req: &TranscribeRequest) -> Result<Transcript, AcppError> {
        let entry = self.config().model(&req.model).ok_or_else(|| AcppError::Protocol("unsupported_model".into()))?;
        if entry.task != "asr" || entry.mode != crate::Mode::Offline {
            return Err(AcppError::Protocol("unsupported_mode".into()));
        }
        let samples = wav_samples(&req.wav)?;
        let mut body = json!({ "model": req.model, "audio": req.wav.to_string_lossy() });
        if let Some(l) = req.language.as_ref().filter(|lang| !(entry.family == "parakeet_tdt" && *lang == "auto")) {
            body["language"] = json!(l);
        }
        if let Some(p) = &req.prompt {
            body["text"] = json!(p);
        }
        if !req.options.is_empty() {
            body["options"] = Value::Object(req.options.clone());
        }
        let mut call = self.http.post(format!("{}/v1/audio/transcriptions/details", self.base)).json(&body);
        if let Some(within) = req.within {
            call = call.timeout(within);
        }
        let resp = call
            .send()
            .map_err(|e| AcppError::Io(format!("audiocpp_server transcription: {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            return Err(recognition_error(status, &resp.json().unwrap_or(Value::Null)));
        }
        let value = resp.json::<Value>().map_err(|e| AcppError::Protocol(format!("invalid transcription response: {e}")))?;
        let transcript = parse_transcript(&value)?;
        transcript.validate_audio(entry.requires_ultra(), samples)?;
        Ok(transcript)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asr_error_routes_survive_without_private_context() {
        for reason in ["CrisperWhisper invalid decoder prompt or token limit", "out of memory",
                       "backend requested but not available", "does not support explicit language selection"] {
            let body = json!({"error":{"message":format!("private {reason}: file.wav"),"type":"private"}});
            let result = recognition_error(400, &body).to_string();
            assert!(result.contains(reason), "{result}");
            assert!(!result.contains("private") && !result.contains("file.wav"));
        }
    }

    #[test]
    fn native_vad_counts_complete_frames_and_checks_audio_length() {
        let mut file = json!({"text":"", "native_vad":{
            "sample_rate":16000, "hop_samples":1280, "start_sample":0,
            "valid_samples":1439, "probabilities":[0.125]
        }});
        let transcript = parse_transcript(&file).unwrap();
        transcript.validate_audio(true, 1439).unwrap();
        assert!(transcript.validate_audio(true, 1440).is_err());
        assert_eq!(transcript.native_vad.unwrap().probabilities, vec![0.125]);
        file["native_vad"]["valid_samples"] = json!(1440);
        assert!(parse_transcript(&file).is_err());
        file["native_vad"]["probabilities"] = json!([0.0, 1.0]);
        assert!(parse_transcript(&file).is_ok());
        for (key, value) in [
            ("start_sample", json!(1280)), ("sample_rate", json!(8000)), ("hop_samples", json!(640)),
            ("valid_samples", json!(-1)), ("probabilities", json!([0, 1.000000001])),
            ("probabilities", json!([null, 1])), ("probabilities", json!([-0.1, 1])),
        ] {
            let mut invalid = file.clone();
            invalid["native_vad"][key] = value;
            assert!(parse_transcript(&invalid).is_err(), "{key}");
        }
        let mut window = file["native_vad"].clone();
        window["start_sample"] = json!(1280);
        window["valid_samples"] = json!(u64::MAX);
        assert!(NativeVad::parse(&window, 1280).is_err());
    }

    #[test]
    fn spans_in_samples_become_seconds() {
        let v: Value = serde_json::from_str(
            r#"{"text":"the task","language":"en","sample_rate":16000,
                "words":[{"word":" the","start_sample":3200,"end_sample":6400,"confidence":0.98},{"word":" ","start_sample":6400,"end_sample":6400},
                         {"word":"task","start_sample":6400,"end_sample":12800,"confidence":0}],
                "timing":{"wall_ms":1.0}}"#,
        )
        .unwrap();
        let t = parse_transcript(&v).unwrap();
        assert_eq!(t.language.as_deref(), Some("en"));
        assert_eq!(t.words.len(), 2);
        assert_eq!(t.words[0], TranscriptWord { text: "the".into(), start: 0.2, end: 0.4, confidence: 0.98 });
        assert_eq!((t.words[1].start, t.words[1].end), (0.4, 0.8));
        assert!(t.segments.is_empty());
    }

    #[test]
    fn spans_without_a_rate_and_a_wrong_wav_are_refused() {
        let v: Value = serde_json::from_str(r#"{"text":"x","words":[{"word":"x","start_sample":1,"end_sample":2}]}"#).unwrap();
        assert!(matches!(parse_transcript(&v), Err(AcppError::Protocol(_))));
        let dir = std::env::temp_dir().join(format!("acpp-asr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("44k.wav");
        let mut w = hound::WavWriter::create(&p, hound::WavSpec { channels: 2, sample_rate: 44_100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        w.write_sample(0i16).unwrap();
        w.write_sample(0i16).unwrap();
        w.finalize().unwrap();
        assert!(matches!(check_16k_mono(&p), Err(AcppError::Input { .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
