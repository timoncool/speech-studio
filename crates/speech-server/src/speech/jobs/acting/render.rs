use super::*;
use crate::app::recognition;
use crate::audio::media::acting_process::TemporaryFlac;

impl Attempt {
    pub(super) fn run(self) -> Result<Value, String> {
        if !crate::jobs::current().is_some_and(|job| job.probe) {
            return Err("single-shot job required".into());
        }
        let book = self.current()?;
        let id = &self.inputs.snapshot.block_id;
        let block = book.blocks().find(|b| b.id == *id).ok_or("missing block")?;
        let scope = Scope {
            ids: Some(vec![id.clone()]), force: true, seed: Some(self.inputs.seed),
            selection: Some(self.inputs.selection.clone()), ..Default::default()
        };
        let (samples, mut take) = with_dispatch(
            &self.inputs.paths, &self.inputs.snapshot.project_id, Some(&scope),
            || self.render(&book, block),
        )?;
        let audio = self.check(&book, block, &mut take, &samples)?;
        self.publish(take, audio)
    }

    fn render(&self, book: &SpeechProject, block: &Block) -> Result<(Vec<f32>, Take), String> {
        self.render_for(book, block, &self.plan, self.inputs.candidate.rate)
    }

    fn render_for(&self, book: &SpeechProject, block: &Block, plan: &pt::PerformancePlan, rate: Option<f64>) -> Result<(Vec<f32>, Take), String> {
        let input = &self.inputs;
        let delivery = delivery::Applied::decode(plan)?;
        let paths = &input.paths;
        let own = input.engine.as_str();
        let manifest = crate::engines::get(own).ok_or("unknown engine")?;
        let language = &input.snapshot.language_plan;
        let lang = &language.speech_lang.effective;
        let text = &input.mapped.engine_text;
        if !language.segments.is_empty() || input.mapped.parts.len() != 1
            || stx::phrases(text, manifest.max_chars.max(1)).len() != 1
            || sp::says_nothing(text) || text.chars().count() > manifest.max_chars
        {
            return Err("candidate requires one phrase".into());
        }
        let mut params = book.checked_params(block)?;
        params.seed_mode = "fixed".into();
        if input.seed < tts_host::SEED_RANGE {
            params.seed = input.seed;
        } else if params.model_profile.is_none() {
            return Err("invalid seed".into());
        }
        params.voxcpm_adapter = Default::default();
        let preset = render_preset(book, block);
        let engine = match &input.model {
            JobSnapshot::Host(host) => LocalEngine::Host(host.bind(&paths.repo_root, own, preset.as_deref())?),
            JobSnapshot::Vox { route, .. } => LocalEngine::vox(paths, route)?,
        };
        let verify = || {
            let tag = match &engine {
                LocalEngine::Host(host) => host.checked_tag(preset.as_deref())?,
                _ => input.model.tag(),
            };
            input.model.verify(own, preset.clone(), &tag)
        };
        verify()?;
        let reference = input.piece().map(|piece| -> Result<_, String> {
            let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
            let wav = dir.path().join("piece.wav");
            crate::audio::wavio::write_mono_f32(&wav, &piece.pcm, piece.audio.sample_rate)?;
            let witness = take_origin::ReferenceWitness::pin(wav, piece.text.clone(), None)?;
            let bound = witness.bind(&paths.repo_root, own, crate::engines::acpp::prepared_reference)?;
            Ok((dir, witness, bound))
        }).transpose()?;
        let speeds = manifest.params.iter().any(|p| p.key == "speed");
        let binding = context(book, block, &self.rows)?.binding;
        let instruction = delivery.direction(&block.direction, delivery::directs(&manifest, input.voice_kind),
            binding.intent.as_deref())?;
        let instruct = instruction.as_deref();
        let req = tts_host::Request {
            pace: if speeds { tts_host::pace_of(params.speed) } else { 1.0 },
            text, lang, preset: preset.as_deref(), instruct,
            ref_wav: reference.as_ref().map(|(_, _, r)| r.input.as_path()),
            ref_text: input.piece().and_then(|p| p.text.as_deref()),
            params: &params, recommended: &params, fresh_seed: input.seed, live: None,
        };
        self.current()?;
        SpeechPaths::check_dispatch()?;
        let result = engine.synth(&req, tts_host::Operation::Block { phrase: 1, joined: false })?;
        self.guard()?;
        verify()?;
        if let Some((_, _, reference)) = &reference {
            reference.verify()?;
            if crate::engines::qwen_tts::is_engine(own)
                && reference.witnessed_audio(result.reference_digest.as_deref()).is_none()
            {
                return Err("unverified candidate reference".into());
            }
        }
        if result.seed != input.seed || !result.defects.is_empty() || result.sr <= 0
            || result.samples.is_empty() || result.samples.iter().any(|s| !s.is_finite())
        {
            return Err("invalid candidate response".into());
        }
        let mut samples = delivery.shape(resample_to(result.samples, result.sr), SR)?;
        fade_edges(&mut samples, SR);
        let rate = rate.unwrap_or(1.0);
        if rate != 1.0 { samples = at_rate(&samples, rate)?; }
        let duration = samples.len() as f64 / SR as f64;
        let (fit_lead, fit_over) = kept_fit(book, block, duration);
        let take = Take {
            n: last_attempt(block, 1)?, source: "managed".into(), created: sp::now(),
            engine: input.adapter_version.clone(), voice: input.voice_id.clone(),
            text: block.text.clone(), spoken_lang: Some(lang.clone()), spoken_text: Some(request_words(text)),
            direction: block.direction.clone(), seed: result.seed, temperature: result.temperature,
            synth_secs: result.seconds, top_k: params.top_k, top_p: params.top_p, max_tokens: params.max_tokens,
            key: self.keys.render_key.clone(), duration, fit_lead, fit_over, fit_stretch: rate, native_speed: 1.0,
            flawed: result.flawed.into_iter().map(str::to_owned).collect(),
            ..Default::default()
        };
        Ok((samples, take))
    }

    fn check(&self, book: &SpeechProject, block: &Block, take: &mut Take, samples: &[f32]) -> Result<TemporaryFlac, String> {
        self.check_with_insertions(book, block, take, samples, &[])
    }

    fn check_with_insertions(
        &self, book: &SpeechProject, block: &Block, take: &mut Take, samples: &[f32], insertions: &[[u32; 2]],
    ) -> Result<TemporaryFlac, String> {
        let p = &self.inputs.paths;
        let guard = || self.guard();
        let (audio, mut check) = qc_shared::check_candidate_at(p, book, block, take, samples, insertions, &guard,
            |file, lang| {
                self.recognition.verify(&p.repo_root, &p.models_root, true)?;
                let files = [(file.to_owned(), lang.to_owned(), block.id.clone())];
                self.recognition.transcribe(&p.models_root, &files, &guard)?.pop().transpose()
            },
            |_, pcm| crate::engines::vad::probabilities(&p.models_root, pcm),
            |file, lang| recognition::second_opinion(&p.repo_root, &p.models_root, file, lang),
            |file, voice| {
                let reference = SimilarityReference::read(p, voice)?.0;
                let mut model = dub_faces::VoiceEmbedder::load(&dub_faces::wespeaker_path(&p.models_root))
                    .map_err(|e| e.to_string())?;
                let mut refs = BTreeMap::new();
                let (_, expected) = reference.embedding(p, &mut refs, |audio| voice_embedding(&mut model, audio))?;
                let actual = voice_embedding(&mut model, file)?;
                if actual.is_empty() || actual.len() != expected.len() {
                    return Err("invalid speaker evidence".into());
                }
                Ok(actual.iter().zip(expected).map(|(a,b)| *a as f64 * *b as f64).sum())
            },
        ).map_err(|e| e.to_string())?;
        if !check.text_checked || check.timed.is_empty() {
            return Err("missing candidate QC evidence".into());
        }
        check.passed &= check.issues.is_empty() && check.similar != Some(false);
        take.qc = Some(check);
        Ok(audio)
    }
}
