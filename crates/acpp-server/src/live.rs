//! Live recognition (app/server/api.md, `POST /v1/audio/transcriptions/live/details`): 16 kHz mono PCM goes to a
//! streaming ASR model as the microphone records it, in one chunked request, and the text comes back as it is heard.
//! The request ends with the terminating chunk; then the model gives `transcript.text.done` with the whole text.

use crate::sse::{next_event, Event};
use crate::asr::{parse_transcript, parse_words, NativeVad};
use crate::{AcppError, Server, Transcript, TranscriptWord};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_stream::StreamExt;

/// What the stream has heard so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveHeard {
    /// The current hypothesis, or committed text when there is no hypothesis.
    pub text: String,
    pub words: Vec<TranscriptWord>,
    /// Only the latest window; finish_details returns the entire track.
    pub native_vad: Option<NativeVad>,
    /// Speech the model's VAD closed, as (start, end) seconds from the start of the request.
    pub segments: Vec<(f64, f64)>,
}

#[derive(Default)]
struct Shared {
    heard: LiveHeard,
    committed: String,
    samples: u64,
    done: Option<Transcript>,
    error: Option<String>,
}

impl Shared {
    fn event(&mut self, v: &Value, ultra: bool) -> Result<(), AcppError> {
        let string = |key: &str| v.get(key).and_then(Value::as_str)
            .ok_or_else(|| AcppError::Protocol(format!("invalid live event field {key}")));
        match string("type")? {
            "transcript.text.partial" => {
                let partial = string("text")?.trim();
                self.heard.text = if partial.is_empty() { self.committed.trim() } else { partial }.to_owned();
            }
            "transcript.text.delta" => {
                self.committed.push_str(string("delta")?);
                self.heard.text = self.committed.trim().to_owned();
            }
            "transcript.text.segment" => {
                let sec = |key: &str| v.get(key).and_then(Value::as_f64)
                    .filter(|x| x.is_finite() && *x >= 0.0)
                    .ok_or_else(|| AcppError::Protocol(format!("invalid segment {key}")));
                let (start, end) = (sec("start")?, sec("end")?);
                if end < start || end > self.samples as f64 / 16_000.0 {
                    return Err(AcppError::Protocol("invalid live segment range".into()));
                }
                self.heard.segments.push((start, end));
            }
            "transcript.words.delta" => {
                let index = v.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok())
                    .filter(|i| *i <= self.heard.words.len())
                    .ok_or_else(|| AcppError::Protocol("invalid live word index".into()))?;
                let words = parse_words(v)?;
                if words.iter().any(|w| w.text.is_empty() || w.end > self.samples as f64 / 16_000.0) {
                    return Err(AcppError::Protocol("invalid live word or sample range".into()));
                }
                self.heard.words.truncate(index);
                self.heard.words.extend(words);
            }
            "transcript.vad.delta" => {
                let start = self.heard.native_vad.as_ref().map_or(0, |vad| vad.start_sample + vad.valid_samples);
                let vad = NativeVad::parse(&v["native_vad"], start)?;
                if vad.valid_samples == 0 || start + vad.valid_samples > self.samples {
                    return Err(AcppError::Protocol("invalid native_vad window length".into()));
                }
                self.heard.native_vad = Some(vad);
            }
            "transcript.text.done" => {
                let mut transcript = parse_transcript(v)?;
                transcript.validate_audio(ultra || self.heard.native_vad.is_some(), self.samples)?;
                if self.heard.native_vad.as_ref().is_some_and(|vad| vad.start_sample + vad.valid_samples != self.samples) {
                    return Err(AcppError::Protocol("incomplete native_vad stream".into()));
                }
                transcript.text = transcript.text.trim().to_owned();
                self.heard.text.clone_from(&transcript.text);
                self.heard.words.clone_from(&transcript.words);
                self.heard.segments = transcript.segments.iter().map(|s| (s.start, s.end)).collect();
                self.done = Some(transcript);
            }
            "error" => return Err(crate::asr::recognition_error(200, v)),
            _ => {}
        }
        Ok(())
    }
}

/// The response body read as a byte stream while the request body still goes out: each read drives the runtime
/// that also sends the microphone's pieces.
struct Chunks<'a> {
    rt: &'a tokio::runtime::Runtime,
    resp: reqwest::Response,
    piece: Vec<u8>,
    at: usize,
}

impl Read for Chunks<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.at >= self.piece.len() {
            match self.rt.block_on(self.resp.chunk()) {
                Ok(Some(c)) => {
                    self.piece = c.to_vec();
                    self.at = 0;
                }
                Ok(None) => return Ok(0),
                Err(e) => return Err(std::io::Error::other(e)),
            }
        }
        let n = buf.len().min(self.piece.len() - self.at);
        buf[..n].copy_from_slice(&self.piece[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// One live request. `feed` sends samples and returns what is heard so far; `finish` ends the speech and waits
/// for the whole text.
pub struct LiveAsr {
    to: Option<UnboundedSender<Vec<u8>>>,
    shared: Arc<Mutex<Shared>>,
    worker: Option<JoinHandle<()>>,
}

fn live_url(base: &str, model: &str, family: &str, language: &str, silence_ms: Option<u32>)
    -> Result<reqwest::Url, AcppError>
{
    let mut url = reqwest::Url::parse(&format!("{base}/v1/audio/transcriptions/live/details"))
        .map_err(|e| AcppError::Io(e.to_string()))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("model", model).append_pair("sample_rate", "16000");
        if family == "gigaam_asr" {
            q.append_pair("options", &json!({"return_timestamps":"true"}).to_string());
        }
        if !language.is_empty() && !(family == "parakeet_tdt" && language == "auto") {
            q.append_pair("language", language);
        }
        if let Some(ms) = silence_ms {
            q.append_pair("chunking_strategy", &json!({ "type": "server_vad", "silence_duration_ms": ms }).to_string());
        }
    }
    Ok(url)
}

impl Server {
    /// Opens a live request to `model` (a `Mode::Streaming` ASR entry). `language` empty lets the model choose;
    /// `silence_ms` closes a segment after that much silence when the model has a streaming VAD.
    pub fn live_asr(&self, model: &str, language: &str, silence_ms: Option<u32>) -> Result<LiveAsr, AcppError> {
        let entry = self.config().model(model).ok_or_else(|| AcppError::Protocol("unsupported_model".into()))?;
        if entry.task != "asr" || entry.mode != crate::Mode::Streaming {
            return Err(AcppError::Protocol("unsupported_mode".into()));
        }
        let ultra = entry.requires_ultra();
        let url = live_url(&self.base, model, &entry.family, language, silence_ms)?;
        let (to, from) = unbounded_channel::<Vec<u8>>();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let s = shared.clone();
        let worker = std::thread::spawn(move || {
            let fail = |e: String| s.lock().unwrap_or_else(|p| p.into_inner()).error = Some(e);
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => return fail(format!("audiocpp_server live recognition: {e}")),
            };
            let http = match reqwest::Client::builder().no_proxy().build() {
                Ok(c) => c,
                Err(e) => return fail(format!("audiocpp_server live recognition: HTTP client: {e}")),
            };
            let pieces = UnboundedReceiverStream::new(from).map(Ok::<_, std::io::Error>);
            let body = reqwest::Body::wrap_stream(pieces);
            let resp = match rt.block_on(http.post(url).header("Content-Type", "application/octet-stream").body(body).send()) {
                Ok(r) => r,
                Err(e) => return fail(format!("audiocpp_server live recognition: {e}")),
            };
            let status = resp.status();
            if !status.is_success() {
                return fail(format!("audiocpp_server live recognition: {status}"));
            }
            let mut reader = std::io::BufReader::new(Chunks { rt: &rt, resp, piece: Vec::new(), at: 0 });
            loop {
                let ev = match next_event(&mut reader) {
                    Ok(Some(Event::Data(d))) => d,
                    Ok(Some(Event::Done)) | Ok(None) =>
                        return fail("the live request ended without transcript.text.done".into()),
                    Err(e) => return fail(format!("audiocpp_server live recognition: {e}")),
                };
                let v: Value = match serde_json::from_str(&ev) {
                    Ok(v) => v,
                    Err(e) => return fail(format!("audiocpp_server live recognition: not JSON ({e})")),
                };
                let mut g = s.lock().unwrap_or_else(|p| p.into_inner());
                if let Err(error) = g.event(&v, ultra) {
                    g.error = Some(error.to_string());
                    return;
                }
                if g.done.is_some() {
                    return;
                }
            }
        });
        Ok(LiveAsr { to: Some(to), shared, worker: Some(worker) })
    }
}

impl LiveAsr {
    /// Sends 16 kHz mono samples; answers the text heard so far.
    pub fn feed(&mut self, samples: &[f32]) -> Result<LiveHeard, AcppError> {
        let mut state = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(error) = &state.error {
            return Err(AcppError::Protocol(error.clone()));
        }
        if !samples.is_empty() {
            let total = state.samples.checked_add(samples.len() as u64)
                .ok_or_else(|| AcppError::Protocol("live sample count overflow".into()))?;
            let pcm: Vec<u8> = samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes()).collect();
            let sent = self.to.as_ref().map(|t| t.send(pcm).is_ok()).unwrap_or(false);
            if !sent || state.done.is_some() {
                return Err(AcppError::Protocol("the live request ended before its speech did".into()));
            }
            state.samples = total;
        }
        Ok(state.heard.clone())
    }

    /// Ends the speech and waits for the model's whole text.
    pub fn finish(self) -> Result<String, AcppError> {
        Ok(self.finish_details()?.text)
    }

    pub fn finish_details(mut self) -> Result<Transcript, AcppError> {
        self.to = None;
        if let Some(w) = self.worker.take() {
            w.join().map_err(|_| AcppError::Protocol("live recognition worker panicked".into()))?;
        }
        let mut g = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(e) = &g.error {
            return Err(AcppError::Protocol(e.clone()));
        }
        g.done.take().ok_or_else(|| AcppError::Protocol("the live request ended without transcript.text.done".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(state: Shared) -> LiveAsr {
        LiveAsr { to: None, shared: Arc::new(Mutex::new(state)), worker: None }
    }

    #[test]
    fn only_giga_requests_final_word_times_once() {
        let base = "http://127.0.0.1:1234";
        for (model, lang) in [("v4", "ru"), ("multilingual-v2", "ru-en")] {
            let url = live_url(base, model, "gigaam_asr", lang, Some(700)).unwrap();
            assert_eq!(url.path(), "/v1/audio/transcriptions/live/details");
            let pairs: Vec<_> = url.query_pairs().collect();
            assert_eq!(pairs.len(), 5);
            assert_eq!(pairs[0].1, model);
            assert_eq!(pairs[1].1, "16000");
            assert_eq!(pairs[2].0, "options");
            assert_eq!(pairs[2].1, r#"{"return_timestamps":"true"}"#);
            assert_eq!(pairs[3].1, lang);
            assert_eq!(serde_json::from_str::<Value>(&pairs[4].1).unwrap(),
                json!({"type":"server_vad","silence_duration_ms":700}));
        }
        let other = live_url(base, "other", "parakeet_tdt", "auto", None).unwrap();
        assert_eq!(other.query(), Some("model=other&sample_rate=16000"));
    }

    #[test]
    fn unfinished_or_superseded_words_never_become_final() {
        let mut state = Shared { samples: 1600, ..Shared::default() };
        state.event(&json!({"type":"transcript.words.delta","index":0,"sample_rate":16000,
            "words":[{"word":"draft","start_sample":0,"end_sample":1600}]}), false).unwrap();
        let mut interrupted = live(state);
        assert_eq!(interrupted.feed(&[]).unwrap().words.len(), 1);
        assert!(interrupted.finish_details().is_err());
        let mut state = Shared { samples: 1600, ..Shared::default() };
        state.event(&json!({"type":"transcript.words.delta","index":0,"sample_rate":16000,
            "words":[{"word":"draft","start_sample":0,"end_sample":1600}]}), false).unwrap();
        state.event(&json!({"type":"transcript.text.done","text":"final"}), false).unwrap();
        assert!(live(state).finish_details().unwrap().words.is_empty());
    }

    #[test]
    fn snapshots_and_suffix_revisions_give_way_to_the_canonical_result() {
        let mut state = Shared { samples: 1440, ..Shared::default() };
        for text in ["on", "one"] {
            state.event(&json!({"type":"transcript.text.partial","text":text}), true).unwrap();
            assert_eq!(state.heard.text, text);
        }
        state.event(&json!({"type":"transcript.text.delta","delta":"one "}), true).unwrap();
        state.event(&json!({"type":"transcript.text.partial","text":"one too"}), true).unwrap();
        assert_eq!(state.heard.text, "one too");
        state.event(&json!({"type":"transcript.text.partial","text":""}), true).unwrap();
        assert_eq!(state.heard.text, "one");
        state.event(&json!({"type":"transcript.text.delta","delta":"two"}), true).unwrap();
        assert_eq!(state.heard.text, "one two");
        state.event(&json!({"type":"transcript.text.segment","start":0,"end":0.09}), true).unwrap();
        assert_eq!(state.heard.segments, [(0.0, 0.09)]);
        state.event(&json!({"type":"transcript.words.delta","index":0,"sample_rate":16000,"words":[
            {"word":"one","start_sample":0,"end_sample":320,"confidence":0.9},
            {"word":"too","start_sample":320,"end_sample":640},
            {"word":"many","start_sample":640,"end_sample":960}
        ]}), true).unwrap();
        state.event(&json!({"type":"transcript.words.delta","index":1,"sample_rate":16000,"words":[
            {"word":"two","start_sample":320,"end_sample":1280,"confidence":0.8}
        ]}), true).unwrap();
        assert_eq!(state.heard.words.len(), 2);
        assert_eq!(state.heard.words[0].text, "one");
        assert_eq!(state.heard.words[1], TranscriptWord { text:"two".into(), start:0.02, end:0.08, confidence:0.8 });
        for (start, length, p) in [(0, 1280, 0.25), (1280, 160, 0.75)] {
            state.event(&json!({"type":"transcript.vad.delta","native_vad":{
                "sample_rate":16000,"hop_samples":1280,"start_sample":start,"valid_samples":length,"probabilities":[p]
            }}), true).unwrap();
            assert_eq!(state.heard.native_vad.as_ref().unwrap().probabilities, [p as f32]);
        }
        state.event(&json!({"type":"transcript.text.done","text":" One. ","language":"en","sample_rate":16000,
            "words":[{"word":"One.","start_sample":0,"end_sample":1440,"confidence":1}],
            "segments":[{"text":"One.","start_sample":0,"end_sample":1440}],
            "native_vad":{"sample_rate":16000,"hop_samples":1280,"start_sample":0,
                "valid_samples":1440,"probabilities":[0.125,0.875]}
        }), true).unwrap();
        let result = live(state).finish_details().unwrap();
        assert_eq!(result.text, "One.");
        assert_eq!(result.language.as_deref(), Some("en"));
        assert_eq!(result.words.len(), 1);
        assert_eq!(result.words[0].end, 0.09);
        assert_eq!(result.segments[0].text, "One.");
        assert_eq!(result.native_vad.unwrap().probabilities, [0.125, 0.875]);
    }

    #[test]
    fn incomplete_or_invalid_live_events_fail_without_returning_user_text() {
        let mut state = Shared { samples: 2560, ..Shared::default() };
        for event in [
            json!({"type":"transcript.text.partial"}),
            json!({"type":"transcript.text.delta"}),
            json!({"type":"transcript.text.segment","start":1,"end":0}),
            json!({"type":"transcript.words.delta","index":1,"sample_rate":16000,"words":[]}),
            json!({"type":"transcript.words.delta","index":0,"sample_rate":8000,"words":[]}),
            json!({"type":"transcript.words.delta","index":0,"sample_rate":16000,
                "words":[{"word":"private","start_sample":160,"end_sample":0}]}),
            json!({"type":"transcript.vad.delta","native_vad":{"start_sample":1280,"sample_rate":16000,
                "hop_samples":1280,"valid_samples":1280,"probabilities":[0.2]}}),
            json!({"type":"transcript.text.done","text":"private"}),
            json!({"type":"error","error":{"message":"private"}}),
        ] {
            assert!(!state.event(&event, true).unwrap_err().to_string().contains("private"));
        }
        assert!(live(state).finish_details().is_err());
    }

    #[test]
    fn text_only_models_still_finish_without_vad() {
        let mut state = Shared::default();
        state.event(&json!({"type":"transcript.text.delta","delta":"draft"}), false).unwrap();
        state.event(&json!({"type":"transcript.text.done","text":" final "}), false).unwrap();
        assert_eq!(live(state).finish().unwrap(), "final");
    }
}
