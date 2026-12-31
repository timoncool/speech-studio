//! TinyASR uses the same pinned audio.cpp process, placement and cancellation as file ASR.
use super::{Build, JobSnapshot, ModelEntry};
use acpp_server::{TranscribeRequest, Transcript};
use dub_asr::{Segment, Word};
use std::{path::Path, sync::atomic::AtomicBool};

pub(crate) struct Client {
    job: JobSnapshot,
    entry: ModelEntry,
    build: Build,
    language: String,
}

impl Client {
    pub(crate) fn open(job: &JobSnapshot, unit: &str, path: &Path, language: &str) -> Result<Self, String> {
        let build = super::build_for(crate::engines::models::server_choice(job.models_root(), "asr_backend"))?;
        Ok(Self {
            job: job.clone(), entry: ModelEntry::tinyasr(unit, path), build, language: language.into(),
        })
    }

    pub(crate) fn transcribe(&self, wav: &Path, cancelled: &dyn Fn() -> bool) -> Result<Vec<Segment>, String> {
        self.request(wav, cancelled, acpp_server::Mode::Offline)
    }

    fn request(&self, wav: &Path, cancelled: &dyn Fn() -> bool, mode: acpp_server::Mode) -> Result<Vec<Segment>, String> {
        if cancelled() { return Err("cancelled".into()); }
        let audio = hound::WavReader::open(wav).map_err(|_| "invalid_audio")?;
        if audio.spec().sample_rate != 16_000 || audio.spec().channels != 1 { return Err("invalid_audio".into()); }
        let seconds = audio.duration() as f64 / 16_000.0;
        drop(audio);
        if seconds == 0.0 { return Ok(Vec::new()); }

        let root = self.job.studio_root();
        let mut catalogue = super::models(self.job.models_root());
        let model = &self.entry.id;
        catalogue.retain(|entry| entry.id != *model);
        catalogue.push(self.entry.clone());
        let config = super::config(root, catalogue, self.build);
        let fallback = AtomicBool::new(false);
        let job = crate::jobs::current();
        let stop = job.as_ref().map_or(&fallback, |job| job.cancellation());
        let (_held, call) = super::placement::acquire_mode(&config, model, &self.job, stop, Some(mode))?;
        if cancelled() { return Err("cancelled".into()); }
        let server = super::launch_bound(root, config, self.build, model, &self.job, None, Some(&call))?;
        let request = TranscribeRequest {
            model: model.clone(), wav: wav.into(), language: Some(self.language.clone()),
            prompt: None, within: None,
            options: serde_json::Map::from_iter([("return_timestamps".into(), true.into())]),
        };
        let reply = server.transcribe_details_cancellable(&request, cancelled)
            .map_err(|error| match error {
                acpp_server::AcppError::Cancelled => "cancelled".to_owned(),
                _ => error.to_string(),
            })?;
        if cancelled() { return Err("cancelled".into()); }
        use crate::app::hub::device;
        device::recognized("tinyasr", device::observed(&server, model));
        Ok(segments(reply, seconds))
    }

    pub(crate) fn recognize(&self, pcm: &[f32], cancelled: &dyn Fn() -> bool) -> Result<Vec<Segment>, String> {
        if cancelled() { return Err("cancelled".into()); }
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let wav = dir.path().join("input.wav");
        crate::audio::wavio::write_mono_f32(&wav, pcm, 16_000)?;
        self.request(&wav, cancelled, acpp_server::Mode::Streaming)
    }
}

// Timestamps are validated by acpp-server. Keep each word exactly once, even if
// it straddles two phrases. Never invent per-word timing for plain text.
fn segments(reply: Transcript, seconds: f64) -> Vec<Segment> {
    let words = reply.words.into_iter().map(|w| Word { word:w.text, start:w.start, end:w.end });
    if reply.segments.is_empty() {
        let words: Vec<_> = words.collect();
        if !words.is_empty() {
            return dub_asr::segment_words(&words, dub_asr::SEG_MAX_GAP, dub_asr::SEG_MAX_DUR);
        }
        if reply.text.trim().is_empty() { return Vec::new(); }
        return vec![Segment { start:0.0, end:seconds, text:reply.text, words }];
    }
    let mut chunks: Vec<_> = reply.segments.into_iter()
        .map(|s| Segment { start:s.start, end:s.end, text:s.text, words:Vec::new() }).collect();
    let mut at = 0;
    for word in words {
        let mid = (word.start + word.end) / 2.0;
        while at + 1 < chunks.len() && mid >= (chunks[at].end + chunks[at+1].start) / 2.0 {
            at += 1;
        }
        chunks[at].words.push(word);
    }
    for s in &mut chunks {
        if s.text.trim().is_empty() {
            s.text = dub_asr::join_text(s.words.iter().map(|word| word.word.as_str()));
        }
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;
    use acpp_server::{TranscriptSpan, TranscriptWord};

    #[test]
    fn timed_response_preserves_repetitions_and_original_punctuation() {
        let phrase = |start, end, text:&str| TranscriptSpan {start, end, text:text.into(), confidence:1.0};
        let word = |start, end| TranscriptWord {start, end, text:"да".into(), confidence:1.0};
        let result = segments(Transcript {
            words: vec![word(0.0, 0.4),word(0.9,1.2)],
            segments: vec![phrase(0.0,1.0,"Да."),phrase(1.0,1.5,"Да!")],
            ..Transcript::default()
        },1.5);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].text, "Да.");
        assert_eq!(result[1].text, "Да!");
        assert_eq!(result[0].words.len(), 1);
        assert_eq!(result[1].words.len(), 1);
        assert_eq!(result[1].words[0].start, 0.9);
    }

    #[test]
    fn empty_audio_result_and_text_without_words_are_distinct() {
        assert!(segments(Transcript::default(), 1.0).is_empty());
        let s = segments(Transcript {text:"你好。".into(), ..Transcript::default()}, 1.75);
        assert_eq!(s[0].text,"你好。");
        assert_eq!(s[0].end,1.75);
        assert!(s[0].words.is_empty());
    }
}
