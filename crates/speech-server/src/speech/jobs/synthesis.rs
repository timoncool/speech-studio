
fn request_words(sent: &str) -> String {
    // Drama preserves square-bracket performance events through its adapter.
    static EVENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\[[^\[\]]*\]").expect("performance event")
    });
    stx::visible(&EVENT.replace_all(sent, " "))
}

fn projected_words(prepared: &str, lang: &str, engine: &str) -> String {
    request_words(&stx::projected_speech(prepared, lang, engine, true))
}

fn local_phrases(text: &str, lang: &str, engine: &str, max_chars: usize) -> (Vec<(String, u32)>, stx::Ignored) {
    let (say, ignored) = if engine == speech_engines::catalog::MAT3 {
        crate::speech::preparation::mat3_text(text)
    } else {
        stx::for_engine(text, lang, engine)
    };
    let phrases = if say.is_empty() { Vec::new() } else { stx::phrases(&say, max_chars) };
    (phrases, ignored)
}

#[derive(Default)]
struct RequestWords {
    words: String,
    input: String,
    rates: Vec<(f64, usize)>,
    host_reference: take_origin::HostReference,
}

impl RequestWords {
    fn sent_local(&mut self, engine: &str, phrase: &str, rate: f64, instruct: Option<&str>) {
        // Repair compares the adapter transcript, not the native engine's
        // control prefix or character filtering. Only origin uses the latter.
        self.push(phrase);
        if engine == crate::engines::models::DRAMA_TTS {
            if let Some(style) = instruct.map(take_origin::drama_style).filter(|s| !s.is_empty()) {
                self.record_input(&format!("[{style}] {phrase}"), rate);
                return;
            }
        }
        if engine != crate::engines::supertonic::ENGINE {
            self.record_input(phrase, rate);
            return;
        }
        // Match supertonic::is_emoji on the final SpeechRequest input,
        // without changing the host's phrase sizing or retry decisions.
        let filtered: String = phrase.chars().filter(|&c| !matches!(c as u32,
            0x1F600..=0x1F64F | 0x1F300..=0x1F5FF | 0x1F680..=0x1F6FF |
            0x1F700..=0x1F77F | 0x1F780..=0x1F7FF | 0x1F800..=0x1F8FF |
            0x1F900..=0x1F9FF | 0x1FA00..=0x1FA6F | 0x1FA70..=0x1FAFF |
            0x2600..=0x26FF | 0x2700..=0x27BF | 0x1F1E6..=0x1F1FF
        )).collect();
        if !filtered.is_empty() {
            self.record_input(&filtered, rate);
        }
    }

    fn push(&mut self, phrase: &str) {
        if !self.words.is_empty() {
            self.words.push(' ');
        }
        self.words.push_str(phrase);
    }

    fn sent(&mut self, phrase: &str, rate: f64) {
        self.push(phrase);
        self.record_input(phrase, rate);
    }

    fn record_input(&mut self, phrase: &str, rate: f64) {
        self.input.push_str(phrase);
        let rate = if (rate - 1.0).abs() > 1e-3 { rate } else { 1.0 };
        let chars = phrase.chars().count();
        if let Some((_, length)) = self.rates.last_mut().filter(|run| run.0 == rate) {
            *length += chars;
        } else {
            self.rates.push((rate, chars));
        }
    }

    fn finish(self, prepared: &str, lang: &str, engine: &str) -> String {
        // Only the pre-adapter spelling distinguishes pronunciation marks from lexical accents.
        if stx::has_stress(prepared) && matches!(stx::adapter(engine), crate::text::adapter::Adapter::Plain { acute: true, .. }) {
            projected_words(prepared, lang, engine)
        } else {
            request_words(&self.words)
        }
    }
}

fn synth_block(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32) -> Result<(Vec<f32>, Value, Take), String> {
    synth_block_spoken(p, pid, project, b, n, None)
}

/// `spoken` — the prepared text to voice instead of the block's own preparation (a fragment's phrase prepared with its
/// block's context); `None` prepares the block as it is.
fn synth_block_spoken(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, spoken: Option<&str>) -> Result<(Vec<f32>, Value, Take), String> {
    if crate::engines::is_cloud(project.engine_of(b)) {
        return synth_block_cloud(p, pid, project, b, n, spoken);
    }
    synth_block_with_spoken(p, pid, project, b, n, &dictionary(p, project), spoken)
}

fn synth_block_with_spoken(p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32, entries: &[crate::text::pron_dict::Entry], spoken: Option<&str>) -> Result<(Vec<f32>, Value, Take), String> {
    let snapshot = JobSnapshot::capture(p, project, b, &mut VoxInputs::default())?;
    let result = synth_local(p, pid, project, b, n, entries, spoken, snapshot.as_ref())?;
    if let Some(selected @ JobSnapshot::Vox { .. }) = &snapshot {
        selected.verify(project.engine_of(b), None, &result.2.engine)?;
    }
    Ok(result)
}

enum LocalEngine {
    Native(NativeVox),
    Host(tts_host::Tts),
    #[cfg(test)]
    VoxTest(voxcpm_tests::Reply),
}

impl LocalEngine {
    fn vox(p: &SpeechPaths, source: &VoxRoute) -> Result<Self, String> {
        let source = match source {
            VoxRoute::Native(route) => return Ok(Self::Native(route.clone())),
            VoxRoute::Base(base) => base,
        };
        #[cfg(test)]
        if let Some(reply) = voxcpm_tests::DISPATCH.take() {
            return Ok(Self::VoxTest(reply(&source.key)));
        }
        tts_host::voxcpm(&p.repo_root, &p.models_root, &source.key).map(Self::Host)
    }

    fn synth(&self, req: &tts_host::Request, operation: tts_host::Operation) -> Result<tts_host::Synth, String> {
        match self {
            Self::Native(route) => route.synth(req),
            Self::Host(engine) => tts_host::synth_for(engine, req, operation),
            #[cfg(test)]
            Self::VoxTest(reply) => reply(req),
        }
    }
}

fn synth_local(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32,
    entries: &[crate::text::pron_dict::Entry], spoken: Option<&str>, snapshot: Option<&JobSnapshot>,
) -> Result<(Vec<f32>, Value, Take), String> {
    synth_local_bound(p, pid, project, b, n, entries, spoken, snapshot, None)
}

fn synth_local_bound(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32,
    entries: &[crate::text::pron_dict::Entry], spoken: Option<&str>, snapshot: Option<&JobSnapshot>,
    generation: Option<&crate::voices::VoiceGeneration>,
) -> Result<(Vec<f32>, Value, Take), String> {
    let render = || -> Result<LocalRender, String> {
        #[cfg(test)]
        if let Some(JobSnapshot::Host(selected)) = snapshot {
            if let Some(render) = render_snapshot_tests::RENDER.take() {
                let revision = if project.voice_of(b).is_some_and(|voice| {
                    preset_of(project.engine_of(b), Some(&voice)).is_none()
                }) {
                    let mut batch = KeyBatch::new(p, project)?;
                    batch.key(b, None);
                    batch.comparison_voice(b)?.map(|(_, _, revision)| revision)
                } else {
                    None
                };
                let (samples, ignored, take) = render(selected, n)?;
                return Ok((samples, ignored, take, revision));
            }
        }
        synth_captured_bound(p, pid, project, b, n, entries, spoken, snapshot, generation)
    };
    let (samples, ignored, mut take, captured) = render()?;
    if let Some(revision) = captured {
        take.key_recording = sp::retake_recording(project, b, revision.clone());
        if take.key_recording.is_none() {
            take.metadata_recording = Some(revision);
        }
    }
    Ok((samples, ignored, take))
}

// The fourth value identifies the library bundle actually prepared for this
// attempt. It is not proof of the host's decoded samples.
type LocalRender = (Vec<f32>, Value, Take, Option<String>);

fn synth_local_captured(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32,
    entries: &[crate::text::pron_dict::Entry], spoken: Option<&str>, snapshot: Option<&JobSnapshot>,
) -> Result<LocalRender, String> {
    synth_captured_bound(p, pid, project, b, n, entries, spoken, snapshot, None)
}

fn synth_captured_bound(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32,
    entries: &[crate::text::pron_dict::Entry], spoken: Option<&str>, snapshot: Option<&JobSnapshot>,
    generation: Option<&crate::voices::VoiceGeneration>,
) -> Result<LocalRender, String> {
    let own = project.engine_of(b);
    let bind = |preset: Option<&str>, permit: Option<&crate::speech::drama_ipa::Permit>| {
        if let Some(permit) = permit {
            return tts_host::bind_fixture(&p.models_root, permit).map(LocalEngine::Host);
        }
        if let Some(JobSnapshot::Vox { route, .. }) = snapshot {
            return LocalEngine::vox(p, route);
        }
        if let Some(JobSnapshot::Host(selected)) = snapshot {
            selected.bind(&p.repo_root, own, preset)
        } else if own == crate::engines::models::DRAMA_TTS {
            tts_host::drama(&p.models_root)
        } else if own == crate::engines::supertonic::ENGINE {
            tts_host::supertonic(&p.repo_root, &p.models_root)
        } else if own == speech_engines::catalog::MAT3 {
            tts_host::mat3(&p.models_root)
        } else if own == crate::engines::audio8::ENGINE {
            tts_host::audio8(&p.repo_root, &p.models_root)
        } else {
            Err(t!("render-model-changed"))
        }.map(LocalEngine::Host)
    };
    synth_with_permit(p, pid, project, b, n, entries, spoken, snapshot, generation, bind, crate::engines::acpp::prepared_reference,
        |engine, req, operation, permit| match (engine, permit) {
            (LocalEngine::Host(host), Some(permit)) => tts_host::synth_fixture(host, req, operation, permit),
            (_, Some(_)) => Err("drama_fixture_changed".into()),
            (_, None) => engine.synth(req, operation),
        },
        |engine, preset| match (snapshot, engine) {
            (Some(selected @ JobSnapshot::Vox { .. }), _) => Ok(selected.tag()),
            (_, LocalEngine::Host(host)) => host.checked_tag(preset),
            (_, LocalEngine::Native(_)) => Err(t!("render-model-changed")),
            #[cfg(test)]
            _ => unreachable!("mock bound outside VoxCPM2"),
        }, |samples| fit_to_cue(project, b, samples))
}

fn reference_limit_for(p: &SpeechPaths, engine: &str) -> f64 {
    let limit = ref_limit(&p.models_root);
    if engine == crate::engines::qwen_tts::ENGINE_STRESS {
        limit.min(crate::engines::qwen_tts::STRESS_REF_SECS)
    } else {
        limit
    }
}

fn synth_local_using<E>(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32,
    entries: &[crate::text::pron_dict::Entry], spoken: Option<&str>, snapshot: Option<&JobSnapshot>,
    bind: impl FnOnce(Option<&str>) -> Result<E, String>,
    prepare_reference: fn(&Path, &Path) -> Result<PathBuf, String>,
    generate: impl FnMut(&E, &tts_host::Request, tts_host::Operation) -> Result<tts_host::Synth, String>,
    checked_tag: impl Fn(&E, Option<&str>) -> Result<String, String>,
    fit: impl FnMut(Vec<f32>) -> Result<Fitted, String>,
) -> Result<LocalRender, String> {
    synth_using_bound(p, pid, project, b, n, entries, spoken, snapshot, None, bind, prepare_reference, generate, checked_tag, fit)
}

fn synth_using_bound<E>(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32,
    entries: &[crate::text::pron_dict::Entry], spoken: Option<&str>, snapshot: Option<&JobSnapshot>,
    generation: Option<&crate::voices::VoiceGeneration>,
    bind: impl FnOnce(Option<&str>) -> Result<E, String>,
    prepare_reference: fn(&Path, &Path) -> Result<PathBuf, String>,
    mut generate: impl FnMut(&E, &tts_host::Request, tts_host::Operation) -> Result<tts_host::Synth, String>,
    checked_tag: impl Fn(&E, Option<&str>) -> Result<String, String>,
    fit: impl FnMut(Vec<f32>) -> Result<Fitted, String>,
) -> Result<LocalRender, String> {
    synth_with_permit(p, pid, project, b, n, entries, spoken, snapshot, generation, |preset, _| bind(preset),
        prepare_reference, |engine, req, op, _| generate(engine, req, op), checked_tag, fit)
}

fn synth_with_permit<E>(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, n: u32,
    entries: &[crate::text::pron_dict::Entry], spoken: Option<&str>, snapshot: Option<&JobSnapshot>,
    generation: Option<&crate::voices::VoiceGeneration>,
    bind: impl FnOnce(Option<&str>, Option<&crate::speech::drama_ipa::Permit>) -> Result<E, String>,
    prepare_reference: fn(&Path, &Path) -> Result<PathBuf, String>,
    mut generate: impl FnMut(&E, &tts_host::Request, tts_host::Operation, Option<&crate::speech::drama_ipa::Permit>) -> Result<tts_host::Synth, String>,
    checked_tag: impl Fn(&E, Option<&str>) -> Result<String, String>,
    mut fit: impl FnMut(Vec<f32>) -> Result<Fitted, String>,
) -> Result<LocalRender, String> {
    let own = project.engine_of(b);
    let drama = own == crate::engines::models::DRAMA_TTS;
    let permit = crate::speech::drama_ipa::Permit::issue(p, pid, project, b, n, spoken)?;
    if permit.is_some() && REPEAT_SEED.with(|seed| seed.get().is_some()) {
        return Err("drama_fixture_changed".into());
    }
    let mut params = take_params(project.checked_params(b)?, n);
    if own == VOXCPM {
        let native = matches!(snapshot, Some(JobSnapshot::Vox { route: VoxRoute::Native(_), .. }));
        if native != project.voxcpm_adapter(b).is_some() {
            return Err(t!("render-model-changed"));
        }
        // Sampling and adapter inheritance are independent; the snapshot owns the latter.
        params.voxcpm_adapter = Default::default();
    }
    crate::jobs::check_cancelled()?;
    let voice = project.voice_of(b);
    let profile_voice = if let Some(profile) = &params.model_profile {
        let builtin = crate::engines::profiles::synthesis::voice_for_block(
            profile, own, project.lang_of(b), &b.text,
            voice.is_some() || b.own_ref.as_ref().is_some_and(|r| !r.file.is_empty()) || b.match_previous.is_some(),
        )?;
        let Some(JobSnapshot::Host(host)) = snapshot else { return Err("unsupported_mode".into()) };
        host.prepare_profile(&p.repo_root, profile)?;
        builtin
    } else { None };
    let manifest = crate::engines::get(own);
    let presets: Vec<&str> = manifest.as_ref().map(|m| m.presets.iter().map(|p| p.id).collect()).unwrap_or_default();
    if drama && voice.is_none() {
        return Err(t!("drama-needs-voice"));
    }
    if own == crate::engines::qwen_tts::ENGINE_STRESS && voice.is_none() {
        return Err(t!("render-qwen-stress-needs-voice"));
    }
    // an engine with its own voices speaks one of them; a library voice there is cloned when the engine clones,
    // otherwise named, not quietly swapped
    let clones_too = manifest.as_ref().is_some_and(|m| m.clone != "none");
    let preset = match (presets.is_empty(), voice.as_deref()) {
        (true, _) => None,
        (false, None) => presets.first().map(|v| v.to_string()),
        (false, Some(v)) if presets.contains(&v) => Some(v.to_string()),
        (false, Some(_)) if clones_too => None,
        (false, Some(v)) => return Err(t!("speech-voice-not-preset", voice = v.to_string(), engine = manifest.as_ref().map_or("", |m| m.name).to_string())),
    };
    let limit = reference_limit_for(p, own);
    let clones = preset.is_none() && profile_voice.is_none();
    let continues = manifest.as_ref().is_some_and(|m| m.continuation);
    let explicit = sp::comparison_replaces_reference(project, b);
    let matched = b.match_previous.as_ref().map(|_| alignment::match_previous(project, b)).transpose()?;
    let matched_audio = matched.as_ref().map(|previous| alignment::recording(p, pid, previous)).transpose()?;
    let own_ref = b.own_ref.as_ref().filter(|r| matched.is_none() && !explicit && clones && !r.file.is_empty());
    if let (Some(JobSnapshot::Vox { reference, .. }), Some(r)) = (snapshot, own_ref) {
        let path = recording_path(&p.workspace.join(pid).join("refs"), &r.file)?;
        let digest = vox_digest(&path)?;
        reference.set((path, digest)).map_err(|_| t!("render-model-changed"))?;
    }
    let continued = if let Some(previous) = &matched {
        if previous.take.duration > limit + 0.5 { return Err("reference too long".into()); }
        Some((previous.source, previous.take))
    } else {
        sp::continuation_source(project, b).filter(|(_, t)| !explicit && own_ref.is_none() && clones && continues && t.duration > 0.5 && t.duration <= limit + 0.5)
    };
    let mut library = None;
    let admitted;
    let mut generation = generation;
    let reference = match (own_ref, continued, voice.as_deref().filter(|_| clones)) {
        (Some(r), _, _) => Some(own_reference(&p.workspace.join(pid), r, limit)?),
        (None, Some((src, take)), _) => {
            let transcript = take_transcript(p, project, src, take, entries)?;
            let reference = continuation_ref(&takes_dir(p, pid), take, &transcript)?;
            if let Some(previous) = &matched {
                let (samples, sr) = crate::audio::wavio::read_mono_f32(&reference.path)?;
                alignment::verify_samples(&samples, sr, take.duration)?;
                if Some(alignment::recording(p, pid, previous)?) != matched_audio {
                    return Err(t!("speech-fragment-edited"));
                }
            }
            Some(reference)
        }
        (None, None, Some(v)) => {
            // Prepare from the same immutable bundle as the card, not a name/mtime cache shared with older audio.
            let vp = crate::voices::VoicePaths { repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone() };
            if own != VOXCPM && own != speech_engines::catalog::MAT3 && permit.is_none() {
                crate::voices::RenderVoice::ensure_inputs(&vp, v, project.lang_of(b), limit)?;
            }
            if generation.is_none() {
                admitted = crate::voices::VoiceGeneration::read(&p.voices_dir, v)?;
                generation = admitted.as_ref();
            }
            let input = generation.ok_or_else(|| t!("voice-missing", name = v.to_owned()))?;
            let source = library.insert(input.render(&p.voices_dir, v, limit, n)?);
            let (path, text) = source.piece();
            Some(take_origin::ReferenceWitness::pin(path, text, Some(source.piece_revision()))?)
        }
        (None, None, None) => None,
    };
    if drama && reference.as_ref().is_some_and(|piece| piece.text.as_deref().is_none_or(|t| t.trim().is_empty())) {
        return Err(match voice.as_deref().filter(|_| own_ref.is_none()) {
            Some(v) if crate::voices::read_transcript(&p.voices_dir, v).is_some() => t!("drama-voice-no-piece", name = v.to_string(), secs = format!("{limit:.0}")),
            Some(v) => t!("drama-voice-no-text", name = v.to_string()),
            None => t!("render-drama-no-ref-text"),
        });
    }
    crate::jobs::check_cancelled()?;
    if let Some(JobSnapshot::Vox { voice, reference: captured, .. }) = snapshot {
        if reference.is_none() {
            return Err(t!("render-voxcpm-needs-voice"));
        }
        if let Some((dir, name, expected)) = voice {
            // The prepared WAV is private to this render. Recheck the durable
            // recording at publication, and guard the private piece through synthesis.
            let source = library.as_ref().ok_or_else(|| t!("render-model-changed"))?;
            let audio = crate::voices::lookup_audio(dir, name)?.ok_or_else(|| t!("render-model-changed"))?;
            let current = (audio.to_path_buf(), vox_digest(&audio)?);
            if captured.get_or_init(|| current.clone()) != &current
                || source.recording_revision() != current.1.to_hex().as_str()
                || generation.is_none_or(|voice| voice.signature() != *expected)
            {
                return Err(t!("render-model-changed"));
            }
        }
    }
    let voice_origin = take_origin::local_voice(profile_voice.as_deref().or(preset.as_deref()), None, None, false)?;
    if params.model_profile.is_some() && profile_voice.is_none() {
        let piece = reference.as_ref().ok_or_else(|| t!("render-audio8-needs-voice"))?;
        if piece.text.as_deref().is_none_or(|text| text.trim().is_empty()) {
            return Err("reference_text_required".into());
        }
    }
    let tag = snapshot.map_or_else(|| engine_tag(p, project, own), JobSnapshot::tag);
    let instruct = Some(b.direction.trim()).filter(|d| !d.is_empty() && (drama || crate::engines::qwen_tts::is_engine(own)));
    let spoken_lang = take_language(project, b);
    let lang = match project.lang_of(b) {
        "auto" if own == speech_engines::catalog::MAT3 => "ru",
        "auto" => "",
        own => own,
    };
    let mut origin = take_origin::Attempt::local(&p.models_root, own, &tag, voice_origin, lang, instruct)?;
    if let Some(permit) = &permit {
        permit.check_saved(p, pid, b)?;
        if generation.is_none_or(|voice| voice.signature() != permit.voice_revision) {
            return Err("drama_fixture_changed".into());
        }
    }
    let engine = bind(preset.as_deref(), permit.as_ref())?;
    let bound_tag = snapshot.map(|_| checked_tag(&engine, preset.as_deref())).transpose()?;
    origin.bound(bound_tag.as_deref())?;
    crate::jobs::check_cancelled()?;
    // Cold Higgs binding prunes the reference cache. Acquire its input and
    // derivative only after that pruning, before the first phrase.
    let engine_reference = reference.as_ref().map(|piece| piece.bind(&p.repo_root, own, prepare_reference)).transpose()?;
    let sent_reference = engine_reference.as_ref().map(|r| r.sent.as_path());
    if let Some(source) = &library {
        source.verify(voice.as_deref().expect("library voice"))?;
    }
    if sent_reference.is_some() {
        origin.set_reference(sent_reference, library.as_ref(), continued.is_some())?;
    }
    let mut ignored = stx::Ignored::default();
    let (mut secs, mut retried, mut flawed) = (0.0, Vec::<String>::new(), Vec::<String>::new());
    let fresh = seed_for(&b.id, n);
    let base_speed = params.speed.max(1e-6);
    let mut native_speed;
    if let Some(seed) = REPEAT_SEED.with(|s| s.get()) {
        params.seed_mode = "fixed".into();
        params.seed = seed % tts_host::SEED_RANGE;
    }
    let stress = sp::stress_applies(project, b, &b.text);
    let prepared = match spoken {
        Some(_) => None,
        None if permit.is_some() => Some(crate::speech::drama_ipa::prepared(p, project, b)?.1),
        None => Some(preparation::prepare(&b.text, &prep_opts(p, project, project.lang_of(b), own, voice.as_deref(), entries, stress)).map_err(|e| t!("stress-failed", detail = e))?),
    };
    let text = spoken.map(str::to_string).or_else(|| prepared.as_ref().map(|p| p.text.clone())).ok_or_else(|| t!("speech-block-silent"))?;
    let max_chars = manifest.as_ref().map_or(usize::MAX, |m| m.max_chars.max(1));
    let speeds = manifest.as_ref().is_some_and(|m| m.params.iter().any(|s| s.key == "speed"));
    if let Some(ahead) = tempo_ahead(project, b).filter(|_| speeds) {
        params.speed = (params.speed * ahead).min(SPEED_MAX);
    }
    // what the take's engine speed is against the block's own: `fit_stretch` does not record this, and a fragment spliced
    // into the take must be voiced at this tempo to sound like the audio it stands among
    native_speed = (params.speed / base_speed).max(1.0);
    let live = std::sync::Arc::new(crate::speech::live::Phrase::begin(pid, &b.id));
    let said_in = profile_voice.clone().or_else(|| preset.clone()).or_else(|| voice.clone()).unwrap_or_default();
    live.voiced(&p.workspace, &format!("{own}|{said_in}"), voice_norm(project, voice.as_deref()).lufs);
    let mut receipt = None;
    let mut render = |params: &tts_host::Params, salt: u64, live: Option<&std::sync::Arc<crate::speech::live::Phrase>>| -> Result<(Vec<f32>, u64, f64, RequestWords), String> {
        let mut out: Vec<f32> = Vec::new();
        let mut words = RequestWords::default();
        let (mut seed, mut temperature) = (0u64, params.temperature);
        let correction = matched.as_ref().and_then(|m| m.correction).unwrap_or(1.0);
        let mut rate = correction;
        let mut phrase_number = 0;
        for (k, piece) in stx::pieces(&text).into_iter().enumerate() {
            match piece {
                Piece::Pause(ms) => {
                    if let Some(l) = live {
                        l.pause(ms, SR);
                    }
                    out.extend(std::iter::repeat_n(0.0, (SR as u64 * ms as u64 / 1000) as usize))
                }
                Piece::Rate(r) => rate = r * correction,
                Piece::Say(text) => {
                    let retimed = (rate - 1.0).abs() > 1e-3;
                    let (cut, ig) = if let Some(permit) = &permit {
                        let input = permit.input();
                        if text != input.source || rate != 1.0 || k != 0 || input.engine_text.chars().count() > max_chars {
                            return Err("drama_fixture_changed".into());
                        }
                        (vec![(input.engine_text.clone(), 0)], stx::Ignored::default())
                    } else {
                        local_phrases(&text, lang, own, max_chars)
                    };
                    ignored.accent |= ig.accent;
                    ignored.phonemes |= ig.phonemes;
                    ignored.stress |= ig.stress;
                    for (j, (phrase, gap)) in cut.iter().enumerate() {
                        // a cut between words is no pause: the pieces meet with a crossfade instead of a gap
                        let joined = *gap == stx::WORD_GAP_MS;
                        let joins_next = cut.get(j + 1).is_some_and(|(_, g)| *g == stx::WORD_GAP_MS);
                        if *gap > 0 && !joined {
                            if let Some(l) = live {
                                l.pause(*gap, SR);
                            }
                            out.extend(std::iter::repeat_n(0.0, (SR * gap / 1000) as usize));
                        }
                        let recommended = crate::engines::recommended_sampling(own, params);
                        let req = tts_host::Request {
                            pace: if speeds { tts_host::pace_of(params.speed) } else { 1.0 },
                            text: phrase,
                            lang,
                            ref_wav: engine_reference.as_ref().map(|r| r.input.as_path()),
                            ref_text: reference.as_ref().and_then(|piece| piece.text.as_deref()),
                            preset: preset.as_deref(),
                            instruct,
                            params,
                            recommended: &recommended,
                            fresh_seed: fresh.wrapping_add(salt).wrapping_add(k as u64).wrapping_add((j as u64) << 32),
                            live: live.filter(|_| !retimed).cloned(),
                        };
                        phrase_number += 1;
                        let operation = tts_host::Operation::Block { phrase: phrase_number, joined: joined || joins_next };
                        if let Some(voice) = generation {
                            voice.verify(&p.voices_dir)?;
                        }
                        if let Some(expected) = project.voxcpm_adapter(b) {
                            SpeechPaths::check_dispatch()?;
                            let current = crate::speech::load(&p.workspace, pid)?;
                            let actual = if b.id == "try" {
                                b
                            } else {
                                current.blocks().find(|block| block.id == b.id).ok_or_else(|| t!("speech-fragment-edited"))?
                            };
                            if current.voxcpm_adapter(actual) != Some(expected)
                                || (b.id != "try" && current.voice_of(actual) != project.voice_of(b))
                            {
                                return Err(t!("render-model-changed"));
                            }
                        }
                        if let Some(permit) = &permit {
                            permit.check_saved(p, pid, b)?;
                            permit.check_request(&req)?;
                            if receipt.is_some() { return Err("drama_fixture_changed".into()); }
                        }
                        let s = generate(&engine, &req, operation, permit.as_ref())?;
                        #[cfg(speech_profile = "neutts")]
                        if own == crate::engines::profiles::synthesis::NEUTTS {
                            crate::engines::profiles::synthesis::check_neutts_audio(s.sr, &s.samples)?;
                        }
                        if let Some(permit) = &permit {
                            if s.seed != params.seed { return Err("drama_fixture_changed".into()); }
                            receipt = Some(crate::speech::drama_ipa_receipt::Receipt::sent(p, pid, project, b, permit, &req)?);
                        }
                        crate::jobs::check_cancelled()?;
                        if let Some(reference) = engine_reference.as_ref().filter(|_| crate::engines::qwen_tts::is_engine(own)) {
                            words.host_reference.observe(reference.witnessed_audio(s.reference_digest.as_deref()));
                        }
                        words.sent_local(own, req.text, rate, req.instruct);
                        if phrase_number == 1 {
                            seed = s.seed;
                            temperature = s.temperature;
                        }
                        secs += s.seconds;
                        retried.extend(s.defects.iter().map(|d| d.to_string()));
                        flawed.extend(s.flawed.map(str::to_string).filter(|d| !flawed.contains(d)));
                        let mut samples = resample_to(s.samples, s.sr);
                        if !(joined || joins_next) {
                            fade_edges(&mut samples, SR);
                        } else if !drama {
                            samples = crate::audio::trim::trim_edges(&samples, SR).0;
                        }
                        let samples = if retimed { at_rate(&samples, rate)? } else { samples };
                        if retimed {
                            if let Some(l) = live {
                                l.chunk(&samples, SR);
                            }
                        }
                        if joined {
                            crate::audio::trim::crossfade_join(&mut out, &samples, SR);
                        } else {
                            out.extend(samples);
                        }
                    }
                }
            }
        }
        Ok((out, seed, temperature, words))
    };
    let (out, mut seed, mut temperature, mut words) = render(&params, 0, Some(&live))?;
    if out.is_empty() {
        return Err(t!("speech-block-silent"));
    }
    let mut fitted = fit(out)?;
    if fitted.over && permit.is_none() && !crate::jobs::current().is_some_and(|job| job.probe) {
        // the fitplan ladder of Dub: once more, faster while the engine's speed has room, else another seed
        let mut again = params.clone();
        if speeds && params.speed < SPEED_MAX {
            again.speed = (params.speed * fitted.needed / fitted.stretch.max(1.0)).min(SPEED_MAX);
        } else {
            again.seed_mode = "random".into();
        }
        let (second, s2, t2, second_words) = render(&again, FIT_RETRY_SALT, None)?;
        retried.push("fit".to_string());
        let second = fit(second)?;
        if !second.samples.is_empty() && second.needed < fitted.needed {
            (fitted, params, seed, temperature, words) = (second, again, s2, t2, second_words);
            native_speed = (params.speed / base_speed).max(1.0);
            live.restart();
            live.chunk(&fitted.samples, SR);
        }
    }
    ignored.stress = stx::has_stress(&b.text) && !manifest.as_ref().is_some_and(|m| m.reads.stress);
    let out = fitted.samples;
    let tidy = crate::audio::trim::tidy(&out, SR).samples.len() as f64 / SR as f64;
    let tidy_pauses = project.settings.tidy_pauses.then(|| {
        if crate::text::markup::has_explicit_pause(&b.text) {
            crate::audio::trim::tidy_keeping_pauses(&out, SR).samples.len() as f64 / SR as f64
        } else {
            tidy
        }
    });
    if let Some(reference) = &engine_reference {
        reference.verify()?;
    }
    if let Some(voice) = generation {
        voice.verify(&p.voices_dir)?;
    }
    origin.host_reference = words.host_reference;
    if let Some(previous) = &matched {
        if Some(alignment::recording(p, pid, previous)?) != matched_audio {
            return Err(t!("speech-fragment-edited"));
        }
    }
    origin.delivery(&words.input);
    if let Some(permit) = &permit {
        permit.check_saved(p, pid, b)?;
        if receipt.is_none() || words.input != permit.input().engine_text || fitted.over {
            return Err("drama_fixture_changed".into());
        }
    }
    let take = Take {
        drama_ipa_receipt: receipt,
        matched_audio,
        n,
        seed,
        temperature,
        created: sp::now(),
        source: "synth".into(),
        synth_secs: secs,
        retried,
        duration: out.len() as f64 / SR as f64,
        tidy: Some(tidy),
        tidy_pauses,
        text: b.text.clone(),
        origin: Some(origin.finish(sent_reference, speeds.then_some(params.speed), std::mem::take(&mut words.rates), fitted.stretch)?),
        spoken_text: Some(if permit.is_some() { b.text.clone() } else { words.finish(&text, lang, own) }),
        spoken_lang: Some(spoken_lang),
        direction: b.direction.clone(),
        inserted_silence: Some(stx::written_pause(&b.text).inserted_s),
        top_k: params.top_k,
        top_p: params.top_p,
        max_tokens: params.max_tokens,
        voice: own_ref.map(|r| format!("ref:{}", r.file)).or(profile_voice).or_else(|| preset.clone()).or_else(|| voice.clone()).unwrap_or_default(),
        engine: if snapshot.is_some() { checked_tag(&engine, preset.as_deref())? } else { tag },
        fit_stretch: fitted.stretch,
        fit_lead: fitted.lead,
        fit_over: fitted.over,
        native_speed,
        first_ms: live.first_ms(),
        heard_ms: live.heard_ms(),
        qc: marked(None, &flawed),
        flawed,
        ..Default::default()
    };
    // Release the piece handle before a standalone render drops its bundle.
    drop(reference);
    let recording = library.as_ref().map(|voice| voice.recording_revision().to_owned());
    if let Some(reference) = engine_reference {
        take_origin::ReferenceJob::keep(library, reference);
    }
    time_aloud(&live, &take);
    live.end(true);
    Ok((out, prepared.as_ref().map(|p| serde_json::to_value(&p.ignored).unwrap_or(Value::Null)).unwrap_or_else(|| serde_json::to_value(&ignored).unwrap_or(Value::Null)), take, recording))
}

#[cfg(test)]
pub(super) fn mock_fixture_render(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, b: &Block, mut observe: impl FnMut(&str),
) -> Result<Take, String> {
    let _references = take_origin::ReferenceJob::default();
    let (_, _, take, _) = synth_local_using(
        p, pid, project, b, 1, &[], None, None, |_| Ok(()),
        |_, _| panic!("Drama uses the library reference"),
        |_, request, _| {
            observe(request.text);
            Ok(tts_host::Synth {
                samples: vec![0.1; 4800], sr: 24000, seed: request.params.seed,
                temperature: request.params.temperature, defects: Vec::new(), seconds: 0.1,
                flawed: None, reference_digest: None,
            })
        },
        |_, _| Ok(crate::engines::models::DRAMA_TTS.into()),
        |samples| fit_to_cue(project, b, samples),
    )?;
    Ok(take)
}

struct Fitted {
    samples: Vec<f32>,
    stretch: f64,
    lead: f64,
    over: bool,
    /// Во сколько раз клип длиннее места, что ему нашлось; 1 — влез без ускорения.
    needed: f64,
}

/// Быстрее этого движок со скоростью речи не разгоняется подгонкой.
const SPEED_MAX: f64 = 1.6;
/// Сдвиг сида повтора подгонки, чтобы повтор не совпал с первым синтезом.
const FIT_RETRY_SALT: u64 = 0x5eed_f17;

/// Место реплики блока в проекте по таймкодам: слот от её начала до следующей, сколько тишины перед ней и правила.
fn cue_slot(project: &SpeechProject, b: &Block) -> Option<(dub_core::fit::Slot, f64, dub_core::fit::FitRules)> {
    let (true, Some(start), Some(end)) = (project.settings.timeline, b.start, b.end) else { return None };
    let timed: Vec<&Block> = project.blocks().filter(|x| !x.hidden && x.start.is_some()).collect();
    let at = timed.iter().position(|x| x.id == b.id);
    let next_start = at.and_then(|i| timed.get(i + 1)).and_then(|x| x.start).unwrap_or(end.max(start) + 3600.0);
    let prev_end = at.and_then(|i| i.checked_sub(1)).and_then(|i| timed.get(i)).and_then(|x| x.end).unwrap_or(0.0);
    let rules = dub_core::fit::FitRules {
        speech_rate_on: false,
        qc_duration: true,
        max_stretch: project.settings.max_stretch,
        lead_into_silence: project.settings.lead_into_silence,
    };
    Some((dub_core::fit::slot(start, end, start, next_start, &rules), (start - prev_end).max(0.0), rules))
}

/// Темп заранее (подгонка Dub): во сколько раз быстрее говорить, чтобы текст по оценке длины влез в реплику вместе с
/// тишиной перед ней; None — влезает и так.
fn tempo_ahead(project: &SpeechProject, b: &Block) -> Option<f64> {
    let (slot, free, rules) = cue_slot(project, b)?;
    let lang = match project.lang_of(b) { "auto" => if crate::engines::stress::is_russian(&b.text, "auto") { "ru" } else { "en" }, own => own };
    let est = dub_core::fit::estimate(&crate::speech::text::visible(&b.text), dub_core::fit::table_cps(lang));
    let room = slot.target + dub_core::fit::lead(est, &slot, free, &rules);
    (room > 0.0 && est > room).then(|| (est / room).min(SPEED_MAX))
}

/// В проекте по таймкодам — уложить клип в его реплику (механизм подгонки Dub): до начала следующей реплики;
/// не влезает — начать раньше, в тишину перед репликой; ещё не влезает — ускорить до предела; дальше — пометить.
fn fit_to_cue(project: &SpeechProject, b: &Block, samples: Vec<f32>) -> Result<Fitted, String> {
    let clip = samples.len() as f64 / SR as f64;
    fit_to_cue_clip(project, b, samples, clip, 1.0)
}

/// `fit_to_cue` with the clip's measured length separate from its samples (a fragment whose trim hides part of them) and
/// the stretch the audio already carries (the take a fragment stands in). `already` limits what of the cap is left for
/// this fit; the take's recorded `fit_stretch` is `already` times the result.
fn fit_to_cue_clip(project: &SpeechProject, b: &Block, samples: Vec<f32>, clip: f64, already: f64) -> Result<Fitted, String> {
    let Some((slot, free, rules)) = cue_slot(project, b) else { return Ok(Fitted { samples, stretch: 1.0, lead: 0.0, over: false, needed: 1.0 }) };
    let lead = dub_core::fit::lead(clip, &slot, free, &rules);
    let needed = dub_core::fit::needed(clip, slot.target + lead);
    if needed <= 1.0 + 1e-6 {
        return Ok(Fitted { samples, stretch: 1.0, lead, over: false, needed });
    }
    let cap = (slot.cap / already.max(1.0)).max(1.0);
    let stretch = needed.min(cap);
    let samples = at_rate(&samples, stretch)?;
    Ok(Fitted { samples, stretch, lead, over: dub_core::fit::over(needed, cap), needed })
}

/// The seconds of silence the text asks for before its first spoken piece and after its last one.
fn edge_pauses(text: &str) -> (f64, f64) {
    use crate::text::markup::Piece;
    let pieces = crate::text::markup::pieces(text);
    let sum = |pieces: &[Piece]| pieces.iter().filter_map(|p| if let Piece::Pause(ms) = p { Some(*ms) } else { None }).sum::<u32>() as f64 / 1000.0;
    match (pieces.iter().position(|p| matches!(p, Piece::Say(_))), pieces.iter().rposition(|p| matches!(p, Piece::Say(_)))) {
        (Some(first), Some(last)) => (sum(&pieces[..first]), sum(&pieces[last + 1..])),
        _ => (0.0, 0.0),
    }
}

/// `samples` with the pauses the text asked for at its edges kept: the edge trim leaves a 60 ms margin of a silent edge, the
/// rest of a requested pause is put back, so the take sounds the pause its text names.
fn keep_edge_pauses(mut samples: Vec<f32>, lead: f64, tail: f64, sr: u32) -> Vec<f32> {
    const EDGE_MARGIN: f64 = 0.060;
    let pad = |want: f64| (((want - EDGE_MARGIN).max(0.0)) * sr as f64).round() as usize;
    let lead = pad(lead);
    if lead > 0 {
        let mut with = vec![0.0f32; lead];
        with.extend_from_slice(&samples);
        samples = with;
    }
    let tail = pad(tail);
    if tail > 0 {
        samples.extend(std::iter::repeat_n(0.0f32, tail));
    }
    samples
}

/// Where a kept recording's length stands against its block's cue: it is not stretched (the recording is kept as it was
/// made), but one longer than its slot is marked `fit_over` so the export does not slide the block after it silently.
pub(crate) fn kept_fit(project: &SpeechProject, b: &Block, clip: f64) -> (f64, bool) {
    let Some((slot, free, rules)) = cue_slot(project, b) else { return (0.0, false) };
    let lead = dub_core::fit::lead(clip, &slot, free, &rules);
    let needed = dub_core::fit::needed(clip, slot.target + lead);
    (lead, needed > 1.0 + 1e-6)
}

// Downstream caches key by path and timestamps. Neither the original nor a
// derivative named only after the block can identify the bytes of this attempt.
fn snapshot_reference(src: &Path, dir: &Path, revision: &str) -> Result<(PathBuf, crate::voices::RenderInput), String> {
    let mut dest = dir.join(revision);
    if let Some(ext) = src.extension() {
        dest.set_extension(ext);
    }
    std::fs::copy(src, &dest).map_err(|e| e.to_string())?;
    let guard = crate::voices::RenderInput::open(&dest)?;
    if crate::voices::audio_revision(&dest)? != revision {
        return Err(t!("speech-fragment-edited"));
    }
    guard.verify(&dest)?;
    Ok((dest, guard))
}

fn recording_path(dir: &Path, file: &str) -> Result<PathBuf, String> {
    let missing = || t!("speech-own-ref-missing", file = file.to_owned());
    if !sp::recording_file(file) {
        return Err(missing());
    }
    let src = dir.join(file);
    let parent = dir.parent().ok_or_else(missing)?.canonicalize().map_err(|_| missing())?;
    let expected = parent.join(dir.file_name().ok_or_else(missing)?).join(file);
    if !src.symlink_metadata().is_ok_and(|m| m.is_file()) || src.canonicalize().map_err(|_| missing())? != expected {
        return Err(missing());
    }
    Ok(src)
}

/// Реф реплики из `refs/` проекта: целиком (продолжение клипа) или его начало до предела рефа.
fn own_reference(project_dir: &Path, r: &sp::OwnRef, limit: f64) -> Result<take_origin::ReferenceWitness, String> {
    let src = recording_path(&project_dir.join("refs"), &r.file)?;
    let preparation = if r.whole {
        take_origin::ProjectPreparation::Whole
    } else {
        take_origin::ProjectPreparation::Limited(limit.to_bits())
    };
    take_origin::ReferenceJob::project(&src, preparation, &r.text, |input| {
        if r.whole || crate::audio::media::duration(input)? <= limit + 0.5 {
            return Ok(input.to_owned());
        }
        let cut = input.with_extension("cut.wav");
        crate::audio::media::trim_ref(input, &cut, 0.0, limit)?;
        Ok(cut)
    })
}

/// Реф продолжения: дубль предыдущего блока (24 кГц моно) и транскрипт того, что в нём сказано.
fn continuation_ref(takes: &Path, take: &sp::Take, transcript: &str) -> Result<take_origin::ReferenceWitness, String> {
    let src = recording_path(takes, &take.file)?;
    take_origin::ReferenceJob::project(&src, take_origin::ProjectPreparation::Continuation(SR), transcript, |input| {
        let wav = input.with_extension("continuation.wav");
        crate::audio::media::extract_audio(input, &wav, SR, 1)?;
        Ok(wav)
    })
}

/// What a take's audio says: the words its engine was given, projected with the engine the take names — the visible
/// words for a cloud provider, the adapter output for a local engine — the way that engine read the text it was given,
/// so a block whose engine or voice changed does not read the take's audio as what its new engine would make of it.
fn take_transcript(p: &SpeechPaths, project: &SpeechProject, b: &Block, take: &Take, entries: &[crate::text::pron_dict::Entry]) -> Result<String, String> {
    if let Some(words) = &take.spoken_text {
        return Ok(words.clone());
    }
    let lang = recorded_language(project, b, take);
    let voice = (!take.voice.is_empty()).then_some(take.voice.as_str());
    let opts = prep_opts(p, project, &lang, take_engine(project, b, take), voice, entries, false);
    Ok(prepared_words_for_check(&take.text, &opts))
}

fn prepared_words_for_check(text: &str, opts: &preparation::Opts) -> String {
    let draft = crate::text::prep::prepare(text, &opts.rules());
    projected_words(&draft.prepared.text, &draft.lang, opts.engine)
}

/// The engine a take was voiced with, from the tag recorded on it (`higgs:q8_0`, `google:gemini-2.5-flash:Zephyr`); a
/// take that names no engine the app has is read with the block's engine.
fn take_engine<'a>(project: &'a SpeechProject, b: &'a Block, take: &'a Take) -> &'a str {
    let named = take.engine.split(':').next().unwrap_or_default();
    if crate::engines::get(named).is_some() { named } else { project.engine_of(b) }
}

/// Фраза в темпе `rate` (atempo ffmpeg, как подгонка длины в Dub): высота голоса не меняется.
fn at_rate(samples: &[f32], rate: f64) -> Result<Vec<f32>, String> {
    let dir = tempfile::Builder::new().prefix("rate-").tempdir().map_err(|e| e.to_string())?;
    let src = dir.path().join("in.wav");
    let dst = dir.path().join("out.wav");
    crate::audio::wavio::write_mono_f32(&src, samples, SR)?;
    crate::audio::media::time_stretch(&src, &dst, rate)?;
    let (out, sr) = crate::audio::wavio::read_mono_f32(&dst)?;
    Ok(resample_to(out, sr as i32))
}

/// Параметры дубля `n`: при сиде «+1» / «−1» сид сдвигается на номер дубля и дальше фиксирован.
fn take_params(mut p: tts_host::Params, n: u32) -> tts_host::Params {
    let range = tts_host::SEED_RANGE;
    let shift = u64::from(n.saturating_sub(1)) % range;
    match p.seed_mode.as_str() {
        "inc" => p.seed = (p.seed + shift) % range,
        "dec" => p.seed = (p.seed + range - shift) % range,
        _ => {}
    }
    p
}

pub(super) fn next_seed(project: &SpeechProject, b: &Block) -> Option<Value> {
    let params = project.params_of(b);
    if !matches!(params.seed_mode.as_str(), "inc" | "dec") {
        return None;
    }
    let engine = crate::engines::get(project.engine_of(b))?;
    if !engine.deterministic_seed || !engine.seed_modes.contains(&params.seed_mode.as_str()) {
        return None;
    }
    let take = last_attempt(b, 1).ok()?;
    let base = params.seed;
    let next = take_params(params, take);
    Some(json!({ "base": base, "mode": next.seed_mode, "take": take, "seed": next.seed }))
}

/// A dictionary rule tried by ear: the phrase as written (no dictionaries) and with this one rule, in the voice asked or
/// the project's, by the project's local engine. The audio is kept in the project's `tries/` by what it was made of.
pub fn try_rule(p: &SpeechPaths, pid: &str, phrase: &str, rule: crate::text::pron_dict::Entry, voice: Option<String>, progress: &dyn Fn(Value)) -> Result<Value, String> {
    let _references = take_origin::ReferenceJob::default();
    let project = crate::speech::load(&p.workspace, pid)?;
    let b = Block { id: "try".into(), voice: voice.filter(|v| !v.trim().is_empty()), text: phrase.trim().to_string(), ..Default::default() };
    if crate::engines::is_cloud(project.engine_of(&b)) {
        return Err(t!("dict-try-local-only"));
    }
    if b.text.is_empty() {
        return Err(t!("dict-try-empty"));
    }
    let rule = crate::text::pron_dict::Entry { enabled: true, ..rule };
    let dir = p.workspace.join(pid).join("tries");
    let voice_of = project.voice_of(&b).unwrap_or_default();
    let engine = project.engine_of(&b);
    let preset = render_preset(&project, &b);
    let mut inputs = VoxInputs::default();
    let snapshot = JobSnapshot::capture(p, &project, &b, &mut inputs)?;
    let profile_generation = if let Some(profile) = &project.params_of(&b).model_profile {
        let Some(JobSnapshot::Host(host)) = &snapshot else { return Err("unsupported_mode".into()) };
        Some(host.prepare_profile(&p.repo_root, profile)?)
    } else { None };
    let lang = project.lang_of(&b);
    let limit = reference_limit_for(p, engine);
    let generation = if engine == VOXCPM {
        inputs.generations.get(&voice_of).cloned()
    } else if !voice_of.is_empty() && preset.is_none()
        && crate::engines::get(engine).is_some_and(|manifest| manifest.clone != "none")
    {
        let paths = crate::voices::VoicePaths {
            repo_root: p.repo_root.clone(), models_root: p.models_root.clone(), voices_dir: p.voices_dir.clone(),
        };
        // Automatic transcription and alignment can themselves change the cache inputs.
        if engine != speech_engines::catalog::MAT3 {
            let _access = crate::voices::RenderVoice::ensure_inputs(&paths, &voice_of, lang, limit)?;
        }
        let voice = crate::voices::VoiceGeneration::read(&p.voices_dir, &voice_of)?
            .ok_or_else(|| t!("voice-missing", name = voice_of.clone()))?;
        Some(std::rc::Rc::new(voice))
    } else {
        None
    };
    let reference = generation.as_ref().map(|voice| (voice.signature(), limit.to_bits()));
    let version = match &snapshot {
        Some(selected) => selected.tag(),
        None => higgs_quant(p),
    };
    let sampling = |book: &SpeechProject| {
        let mut params = book.params_of(&b);
        params.voxcpm_adapter = Default::default();
        params
    };
    let verify = |tag: &str| {
        let fresh = crate::speech::load(&p.workspace, pid)?;
        if fresh.engine_of(&b) != engine || fresh.voice_of(&b) != project.voice_of(&b)
            || sampling(&fresh) != sampling(&project) || fresh.lang_of(&b) != lang
            || fresh.voxcpm_adapter(&b) != project.voxcpm_adapter(&b)
            || (generation.is_some() && reference_limit_for(p, engine) != limit)
        {
            return Err(t!("render-model-changed"));
        }
        if let Some(voice) = &generation {
            voice.verify(&p.voices_dir)?;
        }
        match &snapshot {
            Some(selected) => selected.verify(engine, preset.clone(), tag),
            None => Ok(()),
        }
    };
    let mut out = json!({});
    for (name, entries) in [("before", Vec::new()), ("after", vec![rule])] {
        let stress = sp::stress_applies(&project, &b, &b.text);
        let read = preparation::prepare(&b.text, &prep_opts(p, &project, project.lang_of(&b), project.engine_of(&b), Some(voice_of.as_str()).filter(|v| !v.is_empty()), &entries, stress)).map_err(|e| t!("stress-failed", detail = e))?.text;
        let mut made_of = serde_json::to_vec(&(
            &read, &voice_of, engine, &version, sampling(&project), lang, &reference,
        )).map_err(|e| e.to_string())?;
        if let Some(generation) = &profile_generation {
            made_of.extend_from_slice(generation.as_bytes());
        }
        let file = format!("{}.flac", &blake3::hash(&made_of).to_hex()[..20]);
        let path = dir.join(&file);
        verify(&version)?;
        if !path.try_exists().map_err(|e| format!("{}: {e}", path.display()))? {
            progress(json!({ "type": "progress", "stage": "speech_synth", "msg": if name == "before" { t!("dict-try-before") } else { t!("dict-try-after") } }));
            let (samples, _, take) = synth_local_bound(p, pid, &project, &b, 1, &entries, Some(&read), snapshot.as_ref(), generation.as_deref())?;
            verify(&take.engine)?;
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let staged = tempfile::Builder::new().suffix(".flac").tempfile_in(&dir)
                .map_err(|e| e.to_string())?.into_temp_path();
            write_flac(&samples, &staged)?;
            let _publication = generation.as_ref().map(|voice| voice.publication(&p.voices_dir)).transpose()?;
            verify(&take.engine)?;
            if let Err(e) = staged.persist_noclobber(&path) {
                if e.error.kind() != std::io::ErrorKind::AlreadyExists || !path.is_file() {
                    return Err(format!("{}: {e}", path.display()));
                }
            }
        } else if !path.is_file() {
            return Err(format!("{}: not a file", path.display()));
        }
        out[name] = json!({ "file": file, "text": read });
    }
    verify(&version)?;
    Ok(out)
}

#[cfg(test)]
mod preview_snapshot_tests {
    use super::*;
    use std::{cell::Cell, fs};

    fn select(root: &Path, quant: &str) {
        fs::write(root.join("active.json"), json!({"tts": quant, "tts_backend": "cpu"}).to_string()).unwrap();
    }

    fn fixture(root: &Path) -> (SpeechPaths, String) {
        let p = SpeechPaths {
            repo_root: root.into(), models_root: root.join("models"),
            voices_dir: root.join("voices"), workspace: root.join("workspace"),
        };
        for quant in ["q8_0", "q6_k"] {
            let dir = p.models_root.join(format!("higgs-{quant}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{quant}.gguf")), b"marker").unwrap();
        }
        select(&p.models_root, "q8_0");
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "cot", "Narrator");
        project.settings.engine = "higgs".into();
        project.settings.auto_stress = false;
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        (p, pid)
    }

    fn preview(p: &SpeechPaths, pid: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
        let rule = crate::text::pron_dict::Entry {
            id: "test".into(), find: "cot".into(), say: "cat".into(), ..Default::default()
        };
        try_rule(p, pid, "cot", rule, None, progress)
    }

    fn render(tag: &'static str, sample: f32) {
        render_snapshot_tests::RENDER.set(Some(Box::new(move |snapshot, _| {
            assert_eq!(snapshot.tag(), tag);
            Ok((vec![sample; 4800], Value::Null, Take { engine: snapshot.tag(), ..Default::default() }))
        })));
    }

    #[test]
    fn voice_cache_tracks_recording_language_and_annotation() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid) = fixture(root.path());
        let mut project = crate::speech::load(&p.workspace, &pid).unwrap();
        project.settings.voice = Some("Anna".into());
        project.settings.one_voice = true;
        project.settings.lang = "en".into();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        fs::create_dir_all(&p.voices_dir).unwrap();
        let wav = p.voices_dir.join("Anna.wav");
        let record = |sample| crate::audio::wavio::write_mono_f32(&wav, &vec![sample; 16000], 16000).unwrap();
        record(0.1);
        crate::voices::write_transcript(&p.voices_dir, "Anna", "Sample.").unwrap();
        let original = fs::metadata(&wav).unwrap();
        let replace = |sample| {
            record(sample);
            fs::File::options().write(true).open(&wav).unwrap()
                .set_modified(original.modified().unwrap()).unwrap();
            assert_eq!(fs::metadata(&wav).unwrap().len(), original.len());
        };
        let compare = |sample| preview(&p, &pid, &|_| render("higgs:q8_0", sample)).unwrap();
        let cached = || preview(&p, &pid, &|_| panic!("unexpected synthesis"));
        let changed = |a: &Value, b: &Value| {
            for side in ["before", "after"] {
                assert_ne!(a[side]["file"], b[side]["file"]);
            }
        };
        let first = compare(0.1);
        assert_eq!(cached().unwrap(), first);
        replace(0.2);
        let second = compare(0.2);
        changed(&first, &second);
        assert_eq!(cached().unwrap(), second);
        project.settings.lang = "fr".into();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let french = compare(0.3);
        changed(&second, &french);
        crate::voices::write_transcript(&p.voices_dir, "Anna", "Bonjour.").unwrap();
        let transcript = compare(0.4);
        changed(&french, &transcript);
        crate::voices::write_words(&p.voices_dir, "Anna", &[crate::voices::ref_pick::Word {
            word: "Bonjour.".into(), start: 0.1, end: 0.9,
        }]).unwrap();
        let timed = compare(0.5);
        changed(&transcript, &timed);
        assert_eq!(cached().unwrap(), timed);

        replace(0.6);
        let calls = Cell::new(0);
        let result = preview(&p, &pid, &|_| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                replace(0.7);
            }
            render("higgs:q8_0", 0.6);
        });
        assert!(result.is_err());
        assert_eq!(calls.get(), 2);
        assert_eq!(fs::read_dir(p.workspace.join(&pid).join("tries")).unwrap().count(), 11);
        replace(0.2);
        assert_eq!(cached().unwrap(), timed);
        fs::remove_file(wav).unwrap();
        assert!(cached().is_err());
    }

    #[test]
    fn change_after_lookup_cannot_publish_or_mix_the_pair() {
        let _language = crate::i18n::test_language("en");
        for switch_at in [1, 2] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid) = fixture(root.path());
            let calls = Cell::new(0);
            let result = preview(&p, &pid, &|_| {
                calls.set(calls.get() + 1);
                if calls.get() == switch_at {
                    select(&p.models_root, "q6_k");
                }
                render("higgs:q8_0", 0.1);
            });
            assert_eq!(result.unwrap_err(), t!("render-model-changed"));
            assert_eq!(calls.get(), switch_at);
            let dir = p.workspace.join(&pid).join("tries");
            if dir.exists() {
                assert_eq!(fs::read_dir(dir).unwrap().count(), switch_at - 1);
            }
        }
    }

    #[test]
    fn restoring_selection_does_not_authorize_a_foreign_render() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let (p, pid) = fixture(root.path());
        let result = preview(&p, &pid, &|_| {
            select(&p.models_root, "q6_k");
            let models = p.models_root.clone();
            render_snapshot_tests::RENDER.set(Some(Box::new(move |snapshot, _| {
                assert_eq!(snapshot.tag(), "higgs:q8_0");
                select(&models, "q8_0");
                Ok((vec![0.2; 4800], Value::Null, Take { engine: "higgs:q6_k".into(), ..Default::default() }))
            })));
        });
        assert_eq!(result.unwrap_err(), t!("render-model-changed"));
        assert!(!p.workspace.join(pid).join("tries").exists());
    }

    #[test]
    fn returning_to_a_reuses_only_its_files_and_requires_access() {
        let root = tempfile::tempdir().unwrap();
        let (p, pid) = fixture(root.path());
        let dir = p.workspace.join(&pid).join("tries");
        let audio = |pair: &Value| ["before", "after"].map(|side| {
            fs::read(dir.join(pair[side]["file"].as_str().unwrap())).unwrap()
        });
        let cached = || preview(&p, &pid, &|_| panic!("unexpected synthesis"));
        let a = preview(&p, &pid, &|_| render("higgs:q8_0", 0.1)).unwrap();
        assert_eq!(a["before"]["text"], "cot");
        assert_eq!(a["after"]["text"], "cat");
        let original = audio(&a);
        assert!(original.iter().all(|bytes| bytes.starts_with(b"fLaC")));
        assert_eq!(cached().unwrap(), a);
        select(&p.models_root, "q6_k");
        let b = preview(&p, &pid, &|_| render("higgs:q6_k", 0.2)).unwrap();
        for side in ["before", "after"] {
            assert_ne!(a[side]["file"], b[side]["file"]);
        }
        assert!(original.iter().zip(audio(&b)).all(|(old, new)| *old != new));
        select(&p.models_root, "q8_0");
        assert_eq!(cached().unwrap(), a);
        fs::write(p.models_root.join("active.json"), "{").unwrap();
        assert!(cached().is_err());
        select(&p.models_root, "q8_0");
        fs::remove_file(p.models_root.join("higgs-q8_0/q8_0.gguf")).unwrap();
        assert!(cached().is_err());
        assert_eq!(audio(&a), original);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 4);
    }
}

pub(crate) fn write_flac(samples: &[f32], dst: &Path) -> Result<(), String> {
    let dir = dst.parent().expect("a folder");
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let wav = dir.join(format!(".{}.wav", sp::new_id()));
    crate::audio::wavio::write_mono_f32(&wav, samples, SR)?;
    let made = crate::audio::media::encode_audio(&wav, dst, "flac", false);
    let _ = std::fs::remove_file(&wav);
    made
}
