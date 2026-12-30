use std::{collections::HashMap, ops::Range, path::Path, time::Instant};

use crate::audio::{media, wavio};
use crate::engines::{self, qwen_tts};
use crate::voices::{library as lib, ref_pick, snapshot, VoicePaths};

#[derive(Default)]
pub(in crate::voices) struct Reviews {
    entries: HashMap<String, Entry>,
}

struct Entry {
    owner: String,
    expires: Instant,
    voice: snapshot::VoiceSnapshot,
    span: Range<usize>,
    samples: Vec<f32>,
    rate: u32,
    inherited: Option<String>,
    draft: Option<String>,
}

pub(in crate::voices) struct Review<'a> {
    pub voice: &'a snapshot::VoiceSnapshot,
    pub span: Range<usize>,
    pub samples: &'a [f32],
    pub rate: u32,
    pub inherited: Option<&'a str>,
    pub draft: Option<&'a str>,
}

pub(in crate::voices) struct Modes {
    pub engine: &'static str,
    pub max_samples: usize,
    pub timbre: bool,
    pub ref_text: bool,
}

impl Review<'_> {
    pub fn modes(&self, paths: &VoicePaths, lang: &str) -> Result<Vec<Modes>, String> {
        use super::modes::{reference, Capability, Choice, Mode, FISH};
        let models = &paths.models_root;
        let config = engines::models::try_load_selection(models).map_err(|e| e.to_string())?;
        let limit = match config.get("higgs_ref_secs") {
            None => 12.0,
            Some(value) => value.as_str().and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0.0).ok_or_else(|| t!("voice-ref-invalid"))?,
        };
        let mut modes: Vec<_> = engines::for_window_at(&paths.repo_root, models).iter()
            .filter_map(|engine| self.allowed(models, lang, engine, limit))
            .collect();
        let available = |engine, mode| {
            let choice = Choice { engine, mode, lang, automatic_stress: false };
            reference(self, choice, limit).and_then(|(id, text)| {
                Capability::capture(paths, id, choice, &config, text.map(str::to_owned))
            }).is_ok()
        };
        modes.retain(|m| m.engine != engines::acpp::mat3::MAT || available(m.engine, Mode::Timbre));
        if available(FISH, Mode::RefText) {
            modes.push(Modes {
                engine: FISH, max_samples: (limit * f64::from(self.rate)).floor() as usize,
                timbre: false, ref_text: true,
            });
        }
        Ok(modes)
    }

    fn allowed(&self, models: &Path, lang: &str, engine: &engines::Engine, limit: f64) -> Option<Modes> {
        if engine.unavailable.is_some() || !engines::supports(engine, lang)
            || !(engine.clone == "ref_text" || engine.id == engines::acpp::mat3::MAT)
            || (matches!(engine.id, qwen_tts::ENGINE_STRESS | engines::acpp::mat3::MAT) && lang != "ru")
        {
            return None;
        }
        // The window also lists Qwen installations with only CustomVoice.
        if qwen_tts::is_engine(engine.id) && !qwen_tts::installed(
            models, &engines::models::qwen_quant(models), true, engine.id == qwen_tts::ENGINE_STRESS,
        ) {
            return None;
        }
        let seconds = engine.ref_max_secs.map_or(limit, |max| limit.min(max));
        let max_samples = (seconds * f64::from(self.rate)).floor() as usize;
        let timbre = !engine.ref_text_required;
        let ref_text = engine.clone == "ref_text"
            && self.draft.or(self.inherited).is_some_and(|text| !text.trim().is_empty());
        (self.samples.len() <= max_samples && (timbre || ref_text)).then_some(Modes {
            engine: engine.id, max_samples, timbre, ref_text,
        })
    }
}

impl Reviews {
    fn prune(&mut self) {
        let now = Instant::now();
        self.entries.retain(|_, entry| entry.expires > now);
    }

    pub fn register(
        &mut self, p: &VoicePaths, owner: &str, name: &str, source: &str, span: Range<usize>,
    ) -> Result<String, String> {
        self.prune();
        if owner.trim().is_empty() || span.is_empty() || lib::check_name(name)? != name {
            return Err(t!("voice-ref-invalid"));
        }
        let _namespace = lib::namespace_access(&p.voices_dir)?;
        let _child = lib::read_lock(&p.voices_dir, name)?;
        let voice = snapshot::capture(p, name, source)?;
        let _parent = voice.parent.as_ref().map(|parent| lib::read_lock(&p.voices_dir, &parent.name)).transpose()?;
        let frozen = voice.freeze_audio()?;
        let (audio, rate) = match wavio::take_audio(&frozen.path)? {
            wavio::TakeAudio::Wav(_) => wavio::read_mono_f32(&frozen.path)?,
            wavio::TakeAudio::Flac(_) | wavio::TakeAudio::Unknown => {
                let native_rate = media::audio_rate(&frozen.path)?;
                let work = tempfile::tempdir().map_err(|e| e.to_string())?;
                let decoded = work.path().join("reference.wav");
                media::extract_audio(&frozen.path, &decoded, native_rate, 1)?;
                let (samples, rate) = wavio::read_mono_f32(&decoded)?;
                if rate != native_rate {
                    return Err(t!("voice-ref-invalid"));
                }
                (samples, rate)
            }
        };
        frozen.verify()?;
        if rate == 0 || span.end > audio.len() || audio[span.clone()].iter().any(|x| !x.is_finite()) {
            return Err(t!("voice-ref-invalid"));
        }
        let seconds = |index: usize| index as f64 / f64::from(rate);
        let inherited = voice.words.as_deref().and_then(|words| {
            ref_pick::whole_words_in(words, seconds(audio.len()), seconds(span.start), seconds(span.end))
        }).map(|words| ref_pick::join_reference_words(words.iter().map(|word| word.word.as_str())));
        if !snapshot::same_snapshot(p, &voice)? {
            return Err(lib::CHANGED.into());
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.entries.insert(id.clone(), Entry {
            owner: owner.into(), expires: Instant::now() + super::PREVIEW_LIFETIME,
            voice, samples: audio[span.clone()].to_vec(), span, rate, inherited, draft: None,
        });
        Ok(id)
    }

    pub fn edit(&mut self, p: &VoicePaths, owner: &str, id: &str, draft: Option<String>) -> Result<(), String> {
        if draft.as_ref().is_some_and(|text| text.contains('\0')) {
            return Err(t!("voice-ref-invalid"));
        }
        self.checked(p, owner, id, |entry| {
            entry.draft = draft;
            Ok(())
        })
    }

    pub fn with_review<T>(
        &mut self, p: &VoicePaths, owner: &str, id: &str, use_review: impl FnOnce(Review<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        self.checked(p, owner, id, |entry| use_review(Review {
            voice: &entry.voice, span: entry.span.clone(), samples: &entry.samples, rate: entry.rate,
            inherited: entry.inherited.as_deref(), draft: entry.draft.as_deref(),
        }))
    }

    fn checked<T>(
        &mut self, p: &VoicePaths, owner: &str, id: &str, action: impl FnOnce(&mut Entry) -> Result<T, String>,
    ) -> Result<T, String> {
        self.prune();
        let entry = self.entries.get_mut(id).filter(|entry| entry.owner == owner)
            .ok_or_else(|| t!("voice-transfer-gone"))?;
        let _namespace = lib::namespace_access(&p.voices_dir)?;
        let _child = lib::read_lock(&p.voices_dir, &entry.voice.name)?;
        let _parent = entry.voice.parent.as_ref().map(|parent| lib::read_lock(&p.voices_dir, &parent.name)).transpose()?;
        if !snapshot::same_snapshot(p, &entry.voice)? {
            return Err(lib::CHANGED.into());
        }
        if Instant::now() >= entry.expires {
            return Err(t!("voice-transfer-gone"));
        }
        action(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voices::ref_selection::tests::fixture;
    use std::fs;

    #[test]
    fn native_cut_uses_only_complete_words_and_keeps_edits_private() {
        let (_tmp, p) = fixture();
        let before = lib::voice_revision(&p.voices_dir, "A").unwrap();
        let mut reviews = Reviews::default();
        for span in [1..1, 0..48_001] {
            assert!(reviews.register(&p, "one", "A", "current", span).is_err());
        }
        for (span, text) in [
            (4000..36_000, Some("你好。")), (4001..36_000, None),
            (4000..35_999, None), (4000..36_001, None),
        ] {
            let id = reviews.register(&p, "one", "A", "current", span.clone()).unwrap();
            assert!(!super::super::valid_id(&id));
            reviews.edit(&p, "one", &id, Some("draft".into())).unwrap();
            reviews.with_review(&p, "one", &id, |review| {
                assert_eq!(review.span, span);
                assert_eq!(review.rate, 16_000);
                assert_eq!(review.samples, vec![0.2; span.len()]);
                assert_eq!(review.voice.source, "current");
                assert_eq!(review.voice.revision, before);
                assert_eq!(review.inherited, text);
                assert_eq!(review.draft, Some("draft"));
                Ok(())
            }).unwrap();
        }
        assert_eq!(lib::voice_revision(&p.voices_dir, "A").unwrap(), before);
    }

    #[test]
    fn flac_review_keeps_native_sample_boundaries_and_whole_words() {
        let (tmp, p) = fixture();
        let wav = tmp.path().join("A.wav");
        let flac = tmp.path().join("A.flac");
        let mut samples = vec![0.0; 72_000];
        let span = 6_000..54_000;
        samples[span.clone()].fill(0.25);
        samples[span.start] = -0.5;
        samples[span.end - 1] = 0.75;
        wavio::write_mono_f32(&wav, &samples, 24_000).unwrap();
        media::encode_audio(&wav, &flac, "flac", false).unwrap();
        fs::remove_file(wav).unwrap();
        assert_eq!(wavio::take_audio(&flac).unwrap(), wavio::TakeAudio::Flac(1));

        let mut reviews = Reviews::default();
        let id = reviews.register(&p, "one", "A", "current", span.clone()).unwrap();
        assert!(reviews.with_review(&p, "two", &id, |_| Ok(())).is_err());
        reviews.with_review(&p, "one", &id, |review| {
            assert_eq!(review.rate, 24_000);
            assert_eq!(review.span, span);
            assert_eq!(review.samples, &samples[span.clone()]);
            assert_eq!(review.inherited, Some("你好。"));
            Ok(())
        }).unwrap();
        fs::remove_file(flac).unwrap();
        assert!(reviews.with_review(&p, "one", &id, |_| Ok(())).is_err());
    }

    #[test]
    fn corrupt_compressed_source_never_registers_a_review() {
        let (tmp, p) = fixture();
        fs::remove_file(tmp.path().join("A.wav")).unwrap();
        fs::write(tmp.path().join("A.mp3"), b"not an audio stream").unwrap();
        let mut reviews = Reviews::default();
        assert!(reviews.register(&p, "one", "A", "current", 0..1).is_err());
        assert!(reviews.entries.is_empty());
    }

    #[test]
    fn owner_and_deadline_are_checked_on_reads_and_edits() {
        let (_tmp, p) = fixture();
        let mut reviews = Reviews::default();
        let id = reviews.register(&p, "one", "A", "current", 0..48_000).unwrap();
        assert!(reviews.with_review(&p, "two", &id, |_| Ok(())).is_err());
        assert!(reviews.edit(&p, "two", &id, None).is_err());
        reviews.entries.get_mut(&id).unwrap().expires = Instant::now();
        assert!(reviews.with_review(&p, "one", &id, |_| Ok(())).is_err());
        assert!(reviews.edit(&p, "one", &id, None).is_err());
        assert!(!reviews.entries.contains_key(&id));
    }

    #[test]
    fn changed_bundle_or_parent_cannot_be_used_for_publication() {
        for change in ["text", "parent", "parent text", "missing parent", "missing voice"] {
            let (tmp, p) = fixture();
            let dir = tmp.path();
            for name in ["B", "C"] {
                fs::copy(dir.join("A.wav"), dir.join(format!("{name}.wav"))).unwrap();
            }
            let mut card = lib::read_card(dir, "A").unwrap();
            card.variant_of = "B".into();
            card.variant = "A".into();
            lib::write_card(dir, "A", &card).unwrap();
            let mut reviews = Reviews::default();
            let id = reviews.register(&p, "one", "A", "current", 0..36_000).unwrap();
            reviews.with_review(&p, "one", &id, |review| {
                assert_eq!(review.voice.parent.as_ref().unwrap().name, "B");
                Ok(())
            }).unwrap();
            match change {
                "text" => lib::write_transcript(dir, "A", "updated").unwrap(),
                "parent" => {
                    card.variant_of = "C".into();
                    lib::write_card(dir, "A", &card).unwrap();
                }
                "parent text" => lib::write_transcript(dir, "B", "updated").unwrap(),
                "missing parent" => fs::remove_file(dir.join("B.wav")).unwrap(),
                "missing voice" => fs::remove_file(dir.join("A.wav")).unwrap(),
                _ => unreachable!(),
            }
            assert!(reviews.with_review::<()>(&p, "one", &id, |_| panic!("stale {change}")).is_err());
        }
    }

    #[test]
    fn russian_qwen_requires_clone_weights_and_caps_the_native_sample_count() {
        let (tmp, p) = fixture();
        let root = tmp.path();
        let dir = qwen_tts::dir(root);
        fs::create_dir(&dir).unwrap();
        let quant = engines::models::qwen_quant(root);
        fs::File::create(qwen_tts::talker(root, &quant, true).unwrap()).unwrap();
        fs::File::create(dir.join(qwen_tts::CODEC)).unwrap();
        wavio::write_mono_f32(&root.join("A.wav"), &vec![0.2; 441_001], 44_100).unwrap();
        let mut reviews = Reviews::default();
        let engine = engines::get(qwen_tts::ENGINE_STRESS).unwrap();
        let id = reviews.register(&p, "one", "A", "current", 0..441_000).unwrap();
        reviews.with_review(&p, "one", &id, |review| {
            assert!(review.allowed(root, "ru", &engine, 12.0).is_none());
            fs::File::create(dir.join(qwen_tts::STRESS_LORA)).unwrap();
            assert!(review.allowed(root, "en", &engine, 12.0).is_none());
            assert!(review.allowed(root, "ru", &engine, 9.0).is_none());
            let modes = review.allowed(root, "ru", &engine, 12.0).unwrap();
            assert_eq!(modes.engine, engine.id);
            assert_eq!(modes.max_samples, 441_000);
            assert!(modes.timbre && modes.ref_text);
            Ok(())
        }).unwrap();
        let over = reviews.register(&p, "one", "A", "current", 0..441_001).unwrap();
        reviews.with_review(&p, "one", &over, |review| {
            assert!(review.allowed(root, "ru", &engine, 12.0).is_none());
            Ok(())
        }).unwrap();
    }
}
