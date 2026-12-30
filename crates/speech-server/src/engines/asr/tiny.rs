//! File recognition (including completed Live turns). The streaming Live
//! profile owns its own session and never goes through this adapter.
use super::LiveStop;
use crate::engines::tinyasr::{Choice, Runtime};
use dub_asr::{AsrEngine, AsrError, Segment, SpeakerSegment, Turn};
use std::path::Path;
use std::sync::Arc;

pub(super) fn accepts(language: &str, requested: &str) -> bool {
    let requested = requested.trim();
    requested.is_empty() || requested.eq_ignore_ascii_case("auto")
        || requested.split(['-', '_']).next().is_some_and(|code| code.eq_ignore_ascii_case(language))
}

fn cancelled(stop: Option<&LiveStop>) -> bool {
    crate::jobs::cancelled() || stop.is_some_and(LiveStop::switched)
}

fn check(choice: &Choice, stop: Option<&LiveStop>) -> Result<(), String> {
    if cancelled(stop) { return Err(crate::jobs::CANCELLED.into()); }
    choice.confirm()
}

// Keep the generation pinned until after the native runtime is dropped.
struct Engine {
    runtime: Runtime,
    choice: Choice,
    stop: Option<Arc<LiveStop>>,
}

pub(super) fn open(choice: &Choice, prompt: Option<&str>, stop: Option<Arc<LiveStop>>)
    -> Result<Box<dyn AsrEngine>, String>
{
    if prompt.is_some_and(|p| !p.trim().is_empty()) {
        return Err("unsupported_prompt".into());
    }
    check(choice, stop.as_deref())?;
    let runtime = choice.open()?;
    check(choice, stop.as_deref())?;
    Ok(Box::new(Engine { runtime, choice: choice.clone(), stop }))
}

// AsrEngine's ordered text and timed-word batch defaults call transcribe for
// each file. Reuse the weights, never a previous file's decoding context.
impl AsrEngine for Engine {
    fn transcribe(&mut self, wav: &Path, lang: &str) -> Result<Vec<Segment>, AsrError> {
        let stop = self.stop.as_deref();
        check(&self.choice, stop).map_err(AsrError::Parakeet)?;
        let language = self.choice.language();
        if !accepts(language, lang) {
            return Err(AsrError::Parakeet("unsupported_language".into()));
        }
        let result = self.runtime.file(language)
            .and_then(|mut file| file.transcribe(wav, &|| cancelled(stop)));
        check(&self.choice, stop).map_err(AsrError::Parakeet)?;
        let segments = result.map_err(|reason| match reason {
            "cancelled" => AsrError::Parakeet(crate::jobs::CANCELLED.into()),
            "invalid_audio" => AsrError::WavRead(wav.display().to_string(), reason.into()),
            _ => AsrError::Parakeet(format!("TinyASR: {reason}")),
        })?;
        crate::app::hub::device::recognized("tinyasr", Some("cpu"));
        Ok(segments)
    }

    fn transcribe_turns(&mut self, wav: &Path, turns: &[Turn], lang: &str) -> Result<Vec<SpeakerSegment>, AsrError> {
        let segments = self.transcribe(wav, lang)?;
        let spoken = assign(segments, turns);
        check(&self.choice, self.stop.as_deref()).map_err(AsrError::Parakeet)?;
        Ok(spoken)
    }
}

fn assign(segments: Vec<Segment>, turns: &[Turn]) -> Vec<SpeakerSegment> {
    dub_asr::split_at_speaker_turns(segments, turns).into_iter()
        .map(|(s, speaker)| SpeakerSegment { start: s.start, end: s.end, text: s.text, speaker })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_keeps_the_pinned_language_and_switch_is_not_finish() {
        for lang in ["", "auto", "ru", "ru-RU", "RU_ru"] {
            assert!(accepts("ru", lang));
        }
        assert!(!accepts("ru", "uk"));
        assert!(!accepts("ru", "ru,uk"));
        let stop = LiveStop::default();
        stop.stopped.store(true, std::sync::atomic::Ordering::Release);
        assert!(cancelled(Some(&stop)));
        stop.finish();
        assert!(!cancelled(Some(&stop)));
    }

    #[test]
    fn diarization_keeps_the_original_word_intervals() {
        let segment = Segment {
            start: 0.24, end: 2.52, text: "Да. Да.".into(),
            words: vec![
                dub_asr::Word { word: "Да.".into(), start: 0.24, end: 0.68 },
                dub_asr::Word { word: "Да.".into(), start: 1.48, end: 2.52 },
            ],
        };
        let turns = [
            Turn { start: 0.0, end: 1.0, speaker: 1 },
            Turn { start: 1.0, end: 3.0, speaker: 0 },
        ];
        let spoken = assign(vec![segment], &turns);
        assert_eq!(spoken.iter().map(|s| (s.speaker, s.start, s.end, s.text.as_str())).collect::<Vec<_>>(),
            [(1, 0.24, 0.68, "Да."), (0, 1.48, 2.52, "Да.")]);
    }
}
