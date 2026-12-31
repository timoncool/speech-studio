use std::fs::File;
use std::path::Path;

use acpp_server::asset::Build;
use serde_json::Value;
use speech_engines::voxcpm::ENGINE as VOX;
use speech_setup::{opened_identity, FileIdentity};

use super::snapshot::{Review, Reviews};
use crate::app::SynthesisPlan;
use crate::engines::{self, acpp, audio8, models, qwen_tts, stress, tts_host, voxcpm};
use crate::voices::VoicePaths;

pub(in crate::voices) const FISH: &str = "fish-audio";

#[cfg(test)]
#[path = "fish_tests.rs"]
mod fish_tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::voices) enum Mode {
    Timbre,
    RefText,
}

#[derive(Clone, Copy)]
pub(in crate::voices) struct Choice<'a> {
    pub engine: &'a str,
    pub mode: Mode,
    pub lang: &'a str,
    pub automatic_stress: bool,
}

pub(in crate::voices) struct Capability {
    pub engine: &'static str,
    pub mode: Mode,
    pub lang: String,
    pub automatic_stress: bool,
    pub version: String,
    pub ref_text: Option<String>,
    pub host: Option<tts_host::RenderSnapshot>,
    plan: Option<SynthesisPlan>,
    files: Vec<FileIdentity>,
    build: Option<Build>,
    pub(super) fish: Option<crate::app::audio_tools::trial::Plan>,
    settings: Vec<Option<String>>,
}

pub(in crate::voices) struct Trial {
    pub capability: Capability,
    pub reference_id: String,
    pub voice: String,
    pub revision: String,
    pub source: &'static str,
    pub span: std::ops::Range<usize>,
    pub samples: Vec<f32>,
    pub rate: u32,
    pub text: String,
    pub engine_text: String,
    pub params: tts_host::Params,
}

pub(in crate::voices) fn reference<'a>(
    review: &Review<'a>, choice: Choice<'_>, limit: f64,
) -> Result<(&'static str, Option<&'a str>), String> {
    let (id, required, seconds) = if choice.engine == FISH {
        // S2 Pro is a batch tool, not a catalogue TTS speaker.
        if !qwen_tts::LANGS.contains(&choice.lang) {
            return Err(t!("voice-transfer-language"));
        }
        if review.samples.iter().all(|sample| *sample == 0.0) {
            return Err(t!("voice-ref-invalid"));
        }
        (FISH, true, limit)
    } else {
        let engine = engines::get(choice.engine)
            .filter(|e| e.clone == "ref_text" || (e.id == acpp::mat3::MAT && choice.mode == Mode::Timbre))
            .ok_or_else(|| format!("{}: unsupported transfer engine", choice.engine))?;
        if !engines::supports(&engine, choice.lang) {
            return Err(format!("{}: unsupported language {}", engine.id, choice.lang));
        }
        (engine.id, engine.ref_text_required, engine.ref_max_secs.map_or(limit, |s| s.min(limit)))
    };
    if choice.lang.trim().is_empty() || choice.lang.contains('\0')
        || (matches!(id, qwen_tts::ENGINE_STRESS | acpp::mat3::MAT) && choice.lang != "ru")
    {
        return Err(format!("{id}: invalid language {}", choice.lang));
    }
    if choice.automatic_stress && id != qwen_tts::ENGINE_STRESS {
        return Err(format!("{id}: automatic stress requires Russian Qwen"));
    }
    if review.samples.is_empty() || review.rate == 0
        || review.samples.len() > (seconds * f64::from(review.rate)).floor() as usize
    {
        return Err(format!("{id}: invalid reference (maximum {seconds} s)"));
    }
    let transcript = match choice.mode {
        Mode::Timbre if !required => None,
        Mode::Timbre => return Err(format!("{id}: source transcript required")),
        Mode::RefText => Some(review.draft.or(review.inherited)
            .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
            .ok_or_else(|| format!("{id}: missing source transcript"))?),
    };
    Ok((id, transcript))
}

fn identity(path: &Path, size: Option<u64>) -> Result<FileIdentity, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.len() == 0 || size.is_some_and(|expected| expected != meta.len()) {
        return Err(format!("{}: invalid file size {}", path.display(), meta.len()));
    }
    opened_identity(&file).map_err(|e| format!("{}: {e}", path.display()))
}

impl Capability {
    pub(super) fn capture(
        p: &VoicePaths, id: &'static str, choice: Choice<'_>, selection: &Value, ref_text: Option<String>,
    ) -> Result<Self, String> {
        let root = &p.models_root;
        let keys: &[&str] = match id {
            FISH => &["fish_audio_backend", "fish_audio_codec_window", "fish_audio_cache", "higgs_ref_secs"],
            models::DRAMA_TTS => &["drama_vram_gb"],
            acpp::HIGGS => &["tts_backend", "tts", "higgs_model"],
            qwen_tts::ENGINE | qwen_tts::ENGINE_STRESS => &["tts_backend", "qwen_tts_quant"],
            _ => &["tts_backend"],
        };
        let mut settings = Vec::new();
        for &key in keys {
            let value = selection.get(key).map(|v| v.as_str()
                .filter(|s| match key {
                    "higgs_ref_secs" => s.parse::<f64>().is_ok_and(|seconds| seconds.is_finite() && seconds > 0.0),
                    "tts_backend" => matches!(*s, "auto" | "cpu" | "gpu" | "cuda" | "vulkan"),
                    _ => models::is_selection_value(key, s),
                })
                .map(str::to_owned).ok_or_else(|| format!("{id}: invalid {key}"))).transpose()?;
            settings.push(value);
        }
        let mut files = Vec::new();
        let fixed = matches!(id, models::DRAMA_TTS | audio8::ENGINE | FISH).then_some(id);
        let accent = choice.automatic_stress.then_some(stress::COMPONENT);
        for component_id in fixed.into_iter().chain(accent) {
            let component = crate::setup::manifest().into_iter().find(|c| c.id == component_id)
                .ok_or_else(|| format!("{component_id}: unavailable on this platform"))?;
            for file in component.files {
                let rel = file.dest_rel.strip_prefix("models/").ok_or_else(|| t!("render-model-changed"))?;
                let path = if component_id == audio8::ENGINE {
                    audio8::resolved(&p.repo_root, root)?
                } else if component_id == FISH {
                    let snapshot = acpp::audio_snapshot(&p.repo_root)?;
                    match snapshot.inspect(&p.repo_root, FISH, file.dest_rel).map_err(|e| e.to_string())? {
                        Some(path) if snapshot.belongs_to(&p.repo_root, root) => path,
                        Some(_) => return Err(t!("render-model-changed")),
                        None => root.join(rel),
                    }
                } else {
                    root.join(rel)
                };
                if id == FISH && !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    return Err(t!("audio-tools-missing", model = component.name.clone()));
                }
                files.push(identity(&path, Some(file.size))?);
            }
        }
        let mut plan = None;
        let mut fish = None;
        let build = if qwen_tts::is_engine(id) {
            let role = if id == qwen_tts::ENGINE_STRESS { "base-ru" } else { "base" };
            let quant = match selection.get("qwen_tts_quant") {
                Some(value) => value.as_str().ok_or_else(|| t!("render-model-changed"))?,
                None => qwen_tts::QUANTS[0].0,
            };
            let key = format!("qwen-{role}:{quant}");
            let prepared = SynthesisPlan::preview(&p.repo_root, root, key)?;
            let build = prepared.build;
            plan = Some(prepared);
            build
        } else if id == acpp::mat3::MAT {
            let job = acpp::audio_snapshot(&p.repo_root)?;
            if !job.belongs_to(&p.repo_root, root) {
                return Err(t!("render-model-changed"));
            }
            job.acquire("mat-tts-v3-campplus").map_err(|e| format!("Mat-TTS CAM++: {e:#}"))?;
            None
        } else if id == models::DRAMA_TTS {
            if let Some(error) = models::drama_unavailable(root) {
                return Err(error);
            }
            None
        } else {
            let backend = if id == FISH { "gpu" } else { models::server_choice(root, "tts_backend") };
            let build = acpp::build_for(backend)?;
            if id == FISH && !matches!(build, Build::Cuda12 | Build::Cuda13) {
                return Err(t!("audio-tools-fish-cuda"));
            }
            let program = acpp::program(&p.repo_root, build)?;
            if id == FISH {
                let prepared = crate::app::audio_tools::trial::Plan::capture(&p.repo_root, root, build, selection)?;
                if prepared.exe() != program.path {
                    return Err(t!("render-model-changed"));
                }
                fish = Some(prepared);
            }
            files.push(identity(&program.path, None)?);
            if !program.external {
                let missing = acpp::missing_beside(&p.repo_root, build, &program.path);
                if !missing.is_empty() {
                    return Err(format!("{id}: missing {}", missing.join(", ")));
                }
            }
            Some(build)
        };
        let (host, version) = match id {
            VOX => (None, voxcpm::current_source(root)?.key),
            FISH => (None, crate::setup::FISH_AUDIO_FILE.sha256.to_string()),
            _ => {
                let capture = || tts_host::RenderSnapshot::capture(root, id, None);
                let host = match &plan {
                    Some(plan) => engines::with_prepared(&p.repo_root, root, plan, capture),
                    None => capture(),
                }?.ok_or_else(|| format!("{id}: no transfer model"))?;
                let version = host.tag();
                (Some(host), version)
            }
        };
        Ok(Self {
            engine: id, mode: choice.mode, lang: choice.lang.into(),
            automatic_stress: choice.automatic_stress, version, ref_text, host, plan, files, build, settings, fish,
        })
    }

    pub fn verify(&self, p: &VoicePaths) -> Result<(), String> {
        let selection = models::try_load_selection(&p.models_root).map_err(|e| e.to_string())?;
        let current = Self::capture(p, self.engine, Choice {
            engine: self.engine, mode: self.mode, lang: &self.lang, automatic_stress: self.automatic_stress,
        }, &selection, self.ref_text.clone())?;
        let same_plan = match (&self.plan, &current.plan) {
            (Some(old), Some(new)) => old.same_installation(new),
            (None, None) => true,
            _ => false,
        };
        if !same_plan || self.files != current.files || self.version != current.version
            || self.fish.as_ref().map(|plan| plan.exe()) != current.fish.as_ref().map(|plan| plan.exe())
            || self.build != current.build || self.settings != current.settings
        {
            return Err(t!("render-model-changed"));
        }
        if let Some(host) = &self.host {
            host.verify(self.engine, None, &self.version)?;
        }
        Ok(())
    }
}

impl Reviews {
    pub fn resolve(
        &mut self, p: &VoicePaths, owner: &str, reference_id: &str, choice: Choice<'_>,
    ) -> Result<Capability, String> {
        self.with_review(p, owner, reference_id, |review| {
            let selection = models::try_load_selection(&p.models_root).map_err(|e| e.to_string())?;
            let limit = match selection.get("higgs_ref_secs") {
                None => 12.0,
                Some(v) => v.as_str().and_then(|s| s.parse::<f64>().ok())
                    .filter(|s| s.is_finite() && *s > 0.0).ok_or_else(|| t!("voice-ref-invalid"))?,
            };
            let (id, transcript) = reference(&review, choice, limit)?;
            if qwen_tts::is_engine(id) && !qwen_tts::installed(&p.models_root,
                &models::qwen_quant(&p.models_root), true, id == qwen_tts::ENGINE_STRESS)
            {
                return Err(t!("voice-transfer-model"));
            }
            Capability::capture(p, id, choice, &selection, transcript.map(str::to_owned))
        })
    }

    pub fn trial(
        &mut self, p: &VoicePaths, owner: &str, reference_id: &str, choice: Choice<'_>,
        text: &str, mut params: tts_host::Params,
    ) -> Result<Trial, String> {
        if text.contains('\0') || !text.chars().any(char::is_alphanumeric)
            || (choice.engine == FISH && text.chars().count() > 1200)
        {
            return Err(format!("{}: invalid target text", choice.engine));
        }
        if choice.automatic_stress && (speech_text::markup::has_stress(text) || text.contains('\u{301}')) {
            return Err("Qwen: manual and automatic stress cannot be combined".into());
        }
        params.checked()?;
        if params.seed_mode == "random" {
            params.seed = uuid::Uuid::new_v4().as_u128() as u64 % tts_host::SEED_RANGE;
        }
        params.seed_mode = "fixed".into();
        let capability = self.resolve(p, owner, reference_id, choice)?;
        let engine_text = if capability.engine == qwen_tts::ENGINE_STRESS {
            let marked = if choice.automatic_stress {
                stress::shared(&p.models_root)?.annotate(text)?.text
            } else {
                text.to_owned()
            };
            speech_text::adapter::for_plain(&marked, choice.lang, true, &[]).0
        } else {
            text.to_owned()
        };
        self.with_review(p, owner, reference_id, |review| {
            Ok(Trial {
                capability, reference_id: reference_id.into(), voice: review.voice.name.clone(),
                revision: review.voice.revision.clone(), source: review.voice.source, span: review.span,
                samples: review.samples.to_vec(), rate: review.rate,
                text: text.into(), engine_text, params,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voices::ref_selection::tests::fixture;
    use std::fs;

    #[test]
    fn transfer_matrix_uses_the_selected_cut_not_the_target_or_a_superseded_transcript() {
        let (_tmp, p) = fixture();
        let mut reviews = Reviews::default();
        let id = reviews.register(&p, "one", "A", "current", 4000..36_000).unwrap();
        for draft in [None, Some("  "), Some(" Exact source. ")] {
            reviews.edit(&p, "one", &id, draft.map(str::to_owned)).unwrap();
            reviews.with_review(&p, "one", &id, |review| {
                for (engine, timbre) in [
                    (qwen_tts::ENGINE, true), (qwen_tts::ENGINE_STRESS, true),
                    (acpp::HIGGS, true), (VOX, true), (models::DRAMA_TTS, false),
                    (audio8::ENGINE, false), (FISH, false),
                ] {
                    let choice = Choice { engine, mode: Mode::Timbre, lang: "ru", automatic_stress: false };
                    let sound = reference(&review, choice, 12.0);
                    assert_eq!(sound.is_ok(), timbre, "{engine}");
                    if timbre {
                        assert_eq!(sound.unwrap(), (engine, None));
                    }
                    let text = reference(&review, Choice { mode: Mode::RefText, ..choice }, 12.0);
                    if draft == Some("  ") {
                        assert!(text.is_err(), "{engine}");
                    } else {
                        assert_eq!(text.unwrap(), (engine, draft.or(Some("你好。"))));
                    }
                }
                Ok(())
            }).unwrap();
        }
    }

    #[test]
    fn missing_review_language_and_stress_conflicts_fail_before_model_access() {
        let (_tmp, p) = fixture();
        let mut reviews = Reviews::default();
        let choice = Choice {
            engine: qwen_tts::ENGINE_STRESS, mode: Mode::Timbre, lang: "ru", automatic_stress: true,
        };
        assert_eq!(reviews.resolve(&p, "one", "missing", choice).err().unwrap(), t!("voice-transfer-gone"));
        let id = reviews.register(&p, "one", "A", "current", 0..16_000).unwrap();
        let wrong = Choice { lang: "en", ..choice };
        assert!(reviews.resolve(&p, "one", &id, wrong).err().unwrap().contains("language"));
        for marked in ["зам+ок", "замо\u{301}к"] {
            let error = reviews.trial(&p, "one", &id, choice, marked, tts_host::Params::default());
            assert!(error.err().unwrap().contains("manual"));
        }
        reviews.with_review(&p, "one", &id, |review| {
            let manual = Choice { automatic_stress: false, ..choice };
            assert!(reference(&review, manual, 12.0).is_ok());
            assert!(reference(&review, Choice { engine: qwen_tts::ENGINE, ..choice }, 12.0).is_err());
            Ok(())
        }).unwrap();
    }

    #[test]
    fn frozen_trial_keeps_seed_voice_and_parameters_and_rejects_removed_weights() {
        let (tmp, p) = fixture();
        let root = tmp.path();
        fs::write(root.join("active.json"), r#"{"tts_backend":"cpu"}"#).unwrap();
        let server = acpp::exe(root, Build::Cpu);
        assert!(server.starts_with(root));
        fs::create_dir_all(server.parent().unwrap()).unwrap();
        fs::write(server, b"fixture").unwrap();
        let weight = speech_engines::voxcpm::gguf(root);
        fs::create_dir_all(weight.parent().unwrap()).unwrap();
        let mut data = vec![0; 4096];
        data[..4].copy_from_slice(b"GGUF");
        fs::write(&weight, data).unwrap();
        let mut reviews = Reviews::default();
        let id = reviews.register(&p, "one", "A", "current", 0..16_000).unwrap();
        reviews.edit(&p, "one", &id, Some("Source.".into())).unwrap();
        let params = tts_host::Params {
            seed: 0, seed_mode: "fixed".into(), max_tokens: 128, ..Default::default()
        };
        let mut trials = Vec::new();
        for lang in ["ru", "en"] {
            let choice = Choice { engine: VOX, mode: Mode::RefText, lang, automatic_stress: false };
            let trial = reviews.trial(&p, "one", &id, choice, "Target.", params.clone()).unwrap();
            assert_eq!(trial.capability.lang, lang);
            assert_eq!(trial.capability.engine, VOX);
            assert_eq!(trial.capability.mode, Mode::RefText);
            assert_eq!(trial.params, params);
            assert_eq!(trial.reference_id, id);
            assert_eq!(trial.voice, "A");
            assert_eq!(trial.source, "current");
            assert_eq!(trial.span, 0..16_000);
            assert_eq!(trial.samples.len(), trial.rate as usize);
            assert_eq!(trial.text, "Target.");
            assert_eq!(trial.engine_text, trial.text);
            trial.capability.verify(&p).unwrap();
            trials.push(trial);
        }
        assert_eq!(trials[0].revision, trials[1].revision);
        assert_eq!(trials[0].capability.version, trials[1].capability.version);
        reviews.edit(&p, "one", &id, Some("Later.".into())).unwrap();
        assert_eq!(trials[0].capability.ref_text.as_deref(), Some("Source."));
        fs::remove_file(weight).unwrap();
        assert!(trials[0].capability.verify(&p).is_err());
    }
}
