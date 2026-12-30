//! Language selection for a recognition job. The host owns the detector and its device.

pub use acpp_server::recognition::{
    Download, Model, MODELS, chosen, model, knows, model_path, Helper, LANGID, VAD, helper_path,
    LANGID_MIN_SAMPLES, LangGuess,
};

use crate::{AsrEngine, AsrError, Segment, SpeakerSegment, Turn};
use acpp_server::language::{language_head, validate_ranking, LANGUAGE_ID_SECS};
use std::path::Path;

/// Nemotron 3.5 can lose the first word without a language hint.
pub fn told_the_language(model: &Model) -> bool {
    model.id == "nemotron"
}

pub fn hear(
    model: &Model, pcm16k: &[f32],
    detect: impl FnOnce(&[f32], &[&str]) -> Result<LangGuess, String>,
) -> Result<Option<String>, String> {
    if pcm16k.len() < LANGID_MIN_SAMPLES {
        return Ok(None);
    }
    let head = language_head(pcm16k, LANGID_MIN_SAMPLES).map_err(|e| e.to_string())?;
    let guess = detect(head, model.languages)?;
    validate_ranking(&guess.ranked).map_err(|e| e.to_string())?;
    let (code, p) = &guess.ranked[0];
    if knows(model, code) {
        tracing::info!("recognition: {} is told {code}, heard by VoxLingua107 ({p:.2})", model.name);
        Ok(Some(code.clone()))
    } else {
        tracing::info!("recognition: VoxLingua107 hears {code} ({p:.2}), which {} does not know; it finds the language itself", model.name);
        Ok(None)
    }
}

pub fn wrap_language(
    inner: Box<dyn AsrEngine>, model: &Model, detect: impl Fn(&[f32]) -> Result<Option<String>, String> + 'static,
) -> Box<dyn AsrEngine> {
    if !told_the_language(model) {
        return inner;
    }
    Box::new(HeardLanguage { inner, detect, heard: None })
}

struct HeardLanguage<F> {
    inner: Box<dyn AsrEngine>,
    detect: F,
    heard: Option<String>,
}

impl<F: Fn(&[f32]) -> Result<Option<String>, String>> HeardLanguage<F> {
    fn language(&mut self, wav: &Path, lang: &str) -> Result<String, AsrError> {
        let lang = lang.trim();
        if !lang.is_empty() && !lang.eq_ignore_ascii_case("auto") {
            return Ok(lang.to_string());
        }
        if self.heard.is_none() {
            let (pcm, _) = crate::load_wav_16k_mono_head(wav, Some(LANGUAGE_ID_SECS))?;
            self.heard = (self.detect)(&pcm).map_err(AsrError::Parakeet)?;
        }
        Ok(self.heard.clone().unwrap_or_else(|| "auto".into()))
    }
}

// The trait's serial methods resolve language per file until the first usable recording.
impl<F: Fn(&[f32]) -> Result<Option<String>, String>> AsrEngine for HeardLanguage<F> {
    fn transcribe(&mut self, wav: &Path, lang: &str) -> Result<Vec<Segment>, AsrError> {
        let lang = self.language(wav, lang)?;
        self.inner.transcribe(wav, &lang)
    }

    fn transcribe_turns(&mut self, wav: &Path, turns: &[Turn], lang: &str) -> Result<Vec<SpeakerSegment>, AsrError> {
        let lang = self.language(wav, lang)?;
        self.inner.transcribe_turns(wav, turns, &lang)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{segment_words, Word, SEG_MAX_DUR, SEG_MAX_GAP};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    struct Told(Arc<Mutex<Vec<String>>>);

    impl AsrEngine for Told {
        fn transcribe(&mut self, wav: &Path, lang: &str) -> Result<Vec<Segment>, AsrError> {
            self.0.lock().unwrap().push(lang.to_string());
            if wav == Path::new("aborted") {
                return Err(AsrError::Parakeet("aborted".into()));
            }
            let word = Word { word: wav.to_string_lossy().into_owned(), start: 0.01, end: 0.05 };
            Ok(segment_words(&[word], SEG_MAX_GAP, SEG_MAX_DUR))
        }

        fn transcribe_turns(&mut self, _: &Path, _: &[Turn], lang: &str) -> Result<Vec<SpeakerSegment>, AsrError> {
            self.0.lock().unwrap().push(lang.to_string());
            Ok(Vec::new())
        }
    }

    #[test]
    fn eng_remove_detection() {
        let model = model("nemotron").unwrap();
        let pcm = vec![0.; 480_001];
        assert_eq!(hear(model, &pcm[..7999], |_, _| panic!()).unwrap(), None);
        let heard = hear(model, &pcm, |head, allowed| {
            assert_eq!(head.len(), 480_000);
            assert_eq!(allowed, model.languages);
            Ok(LangGuess { ranked: vec![("ru".into(), 0.9)], allowed_mass: 1.0 })
        }).unwrap();
        assert_eq!(heard.as_deref(), Some("ru"));
        assert_eq!(hear(model, &pcm, |_, _| Err("offline".into())).unwrap_err(), "offline");
        for ranked in [vec![], vec![("ru".into(), f32::NAN)]] {
            assert!(hear(model, &pcm, |_, _| Ok(LangGuess { ranked, allowed_mass: 1.0 })).is_err());
        }
    }

    #[test]
    fn eng_remove_cache() {
        let dir = std::env::temp_dir().join(format!("dub-asr-target-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = |samples: usize| {
            let path = dir.join(format!("{samples}.wav"));
            let spec = hound::WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut writer = hound::WavWriter::create(&path, spec).unwrap();
            for _ in 0..samples {
                writer.write_sample(0i16).unwrap();
            }
            writer.finalize().unwrap();
            path
        };
        let short = wav(4000);
        let long = wav(8000);
        let missing = dir.join("not-read.wav");
        let told = Arc::new(Mutex::new(Vec::new()));
        let mut own = wrap_language(Box::new(Told(told.clone())), model("parakeet-v3").unwrap(), |_| panic!());
        own.transcribe(&missing, "auto").unwrap();
        let model = model("nemotron").unwrap();
        let calls = std::cell::Cell::new(0);
        let mut engine = wrap_language(Box::new(Told(told.clone())), model, move |pcm| {
            hear(model, pcm, |samples, allowed| {
                assert_eq!(samples.len(), 8000);
                assert_eq!(allowed, model.languages);
                calls.set(calls.get() + 1);
                match calls.get() {
                    1 => Err("offline".into()),
                    2 => Ok(LangGuess { ranked: vec![("ru".into(), 0.9)], allowed_mass: 1.0 }),
                    _ => panic!("repeated detection"),
                }
            })
        });
        engine.transcribe(&missing, "en").unwrap();
        engine.transcribe_turns(&short, &[], "").unwrap();
        let results = engine.transcribe_many(&[short.clone(), missing.clone(), long.clone(), long.clone()], "auto");
        assert!(matches!(results.as_slice(), [Ok(_), Err(AsrError::WavRead(..)), Err(AsrError::Parakeet(e)), Ok(_)] if e == "offline"));
        engine.transcribe(&missing, "de").unwrap();
        engine.transcribe_turns(&missing, &[], "").unwrap();
        engine.transcribe_many_words(&[missing], "auto").pop().unwrap().unwrap();
        assert_eq!(*told.lock().unwrap(), ["auto", "en", "auto", "auto", "ru", "de", "ru", "ru"]);
        std::fs::remove_file(short).unwrap();
        std::fs::remove_file(long).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn eng_remove_serial() {
        let told = Arc::new(Mutex::new(Vec::new()));
        let mut engine = wrap_language(Box::new(Told(told.clone())), model("nemotron").unwrap(), |_| panic!());
        let files: Vec<PathBuf> = (0..19).map(|i| {
            if matches!(i, 1 | 17) { "aborted".into() } else { format!("word{i}").into() }
        }).collect();
        let texts = engine.transcribe_many(&files, "ru");
        let words = engine.transcribe_many_words(&files, "ru");
        assert_eq!((texts.len(), words.len()), (19, 19));
        for (i, (text, words)) in texts.into_iter().zip(words).enumerate() {
            if matches!(i, 1 | 17) {
                for error in [text.unwrap_err(), words.unwrap_err()] {
                    assert!(matches!(error, AsrError::Parakeet(e) if e == "aborted"));
                }
            } else {
                let words = words.unwrap();
                assert_eq!(text.unwrap(), format!("word{i}"));
                assert_eq!(words.len(), 1);
                assert_eq!(words[0].word, format!("word{i}"));
                assert_eq!((words[0].start, words[0].end), (0.01, 0.05));
            }
        }
        assert_eq!(*told.lock().unwrap(), ["ru"; 38]);
    }
}
