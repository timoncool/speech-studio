struct PreparedKey {
    dictionary: u64,
    candidates: Option<blake3::Hash>,
    drama_output: Option<blake3::Hash>,
    current: String,
    projected: Option<String>,
    fingerprint: String,
    projection: std::sync::OnceLock<(String, Option<blake3::Hash>)>,
    drama_silent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyIdentity {
    pub render: String,
    pub legacy: Option<String>,
}

impl KeyIdentity {
    pub(crate) fn selected(&self) -> &str {
        self.legacy.as_deref().unwrap_or(&self.render)
    }

    pub(crate) fn into_render(self) -> String {
        self.render
    }

    pub(crate) fn into_selected(self) -> String {
        self.legacy.unwrap_or(self.render)
    }
}

type SharedPreparation = std::sync::Arc<(String, PreparedKey)>;
type BlockKeys = std::collections::HashMap<String, SharedPreparation>;
type IndexedPreparations = std::collections::HashMap<String, (u64, SharedPreparation)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VoxRoute {
    Base(BaseVox),
    Native(NativeVox),
}

impl VoxRoute {
    fn verify(&self) -> Result<(), String> {
        match self {
            Self::Base(base) => base.verify(),
            Self::Native(route) => route.verify(),
        }
    }
}

fn vox_tag(source: &VoxRoute) -> String {
    match source {
        VoxRoute::Base(base) => format!("{VOXCPM}:{}", base.key),
        VoxRoute::Native(route) => format!("{VOXCPM}:voxr-{}", route.key),
    }
}

fn vox_digest(path: &Path) -> Result<blake3::Hash, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hash = blake3::Hasher::new();
    hash.update_reader(file).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(hash.finalize())
}

fn vox_voice(dir: &Path, name: &str) -> Result<String, String> {
    crate::voices::VoiceGeneration::read(dir, name)?.map(|voice| voice.signature())
        .ok_or_else(|| t!("voice-missing", name = name.to_string()))
}

// QueuedSelection has one slot per book; individual takes use only their own route.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct VoxSource {
    base: Option<Result<VoxRoute, String>>,
    assignments: BTreeMap<String, String>,
    versions: BTreeMap<String, Result<VoxRoute, String>>,
}

#[derive(Default)]
struct VoxInputs<'a> {
    book: Option<&'a SpeechProject>,
    adapters: BTreeMap<String, Result<VoxRoute, String>>,
    base: std::cell::OnceCell<Result<VoxRoute, String>>,
    queued: std::cell::OnceCell<VoxSource>,
    voices: BTreeMap<String, Result<String, String>>,
    generations: BTreeMap<String, std::rc::Rc<crate::voices::VoiceGeneration>>,
}

impl VoxInputs<'_> {
    fn adapter(&mut self, p: &SpeechPaths, id: &str) -> Result<&VoxRoute, String> {
        self.adapters.entry(id.to_owned()).or_insert_with(|| {
            NativeVox::capture(&p.repo_root, &p.models_root, id).map(VoxRoute::Native)
        }).as_ref().map_err(Clone::clone)
    }

    fn route(&mut self, p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<&VoxRoute, String> {
        let Some(id) = project.voxcpm_adapter(b) else { return self.base(p) };
        let params = project.checked_params(b)?;
        let defaults = tts_host::Params::default();
        if params.max_tokens != 0 || params.model_profile.is_some() || params.speed != defaults.speed
            || params.steps != defaults.steps || params.top_k != defaults.top_k
            || params.temperature != defaults.temperature || params.top_p != defaults.top_p
        {
            return Err("unsupported_voxr_parameters".into());
        }
        self.adapter(p, id)
    }

    fn source(&mut self, p: &SpeechPaths) -> Result<&VoxSource, String> {
        if self.queued.get().is_none() {
            let mut source = VoxSource::default();
            if let Some(project) = self.book {
                for b in project.blocks().filter(|b| project.engine_of(b) == VOXCPM) {
                    if let Some(id) = project.voxcpm_adapter(b) {
                        source.assignments.insert(b.id.clone(), id.into());
                        source.versions.entry(id.into()).or_insert_with(|| self.adapter(p, id).cloned());
                    } else if source.base.is_none() {
                        source.base = Some(self.base(p).cloned());
                    }
                }
            }
            if source.assignments.is_empty() {
                if let Some(Err(error)) = &source.base { return Err(error.clone()); }
            }
            self.queued.set(source).expect("new queue snapshot");
        }
        Ok(self.queued.get().expect("queue snapshot"))
    }

    fn base(&self, p: &SpeechPaths) -> Result<&VoxRoute, String> {
        self.base.get_or_init(|| {
            voxcpm_source(&p.models_root).map(VoxRoute::Base).inspect_err(|error| tracing::warn!("VoxCPM2: {error}"))
        }).as_ref().map_err(Clone::clone)
    }

    fn voice(&mut self, p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<Option<(String, String)>, String> {
        if b.own_ref.as_ref().is_some_and(|r| !r.file.is_empty()) {
            return Ok(None);
        }
        let name = project.voice_of(b).ok_or_else(|| t!("render-voxcpm-needs-voice"))?;
        let signature = self.voices.entry(name.clone()).or_insert_with(|| {
            let voice = crate::voices::VoiceGeneration::read(&p.voices_dir, &name)?
                .ok_or_else(|| t!("voice-missing", name = name.clone()))?;
            let signature = voice.signature();
            self.generations.insert(name.clone(), std::rc::Rc::new(voice));
            Ok(signature)
        }).clone()?;
        Ok(Some((name, signature)))
    }
}

#[derive(Debug)]
pub(crate) enum JobSnapshot {
    Host(tts_host::RenderSnapshot),
    Vox {
        source: VoxSource,
        route: VoxRoute,
        _weights: Option<crate::voices::voxcpm_apply::Weights>,
        voice: Option<(PathBuf, String, String)>,
        reference: std::cell::OnceCell<(PathBuf, blake3::Hash)>,
    },
}

impl JobSnapshot {
    fn capture(p: &SpeechPaths, project: &SpeechProject, b: &Block, inputs: &mut VoxInputs) -> Result<Option<Self>, String> {
        let own = project.engine_of(b);
        let params = project.checked_params(b)?;
        if own != VOXCPM {
            if own == speech_engines::catalog::MAT3 && !crate::engines::stress::is_russian(&b.text, project.lang_of(b)) {
                return Err("unsupported_language".into());
            }
            let selected = tts_host::RenderSnapshot::capture_for_render(&p.models_root, own, render_preset(project, b))?;
            if let Some(profile) = &params.model_profile {
                selected.as_ref().ok_or_else(|| t!("render-model-changed"))?.select_profile(profile)?;
            }
            return Ok(selected.map(Self::Host));
        }
        let route = inputs.route(p, project, b)?.clone();
        let weights = match &route {
            VoxRoute::Native(native) => Some(native.pin()?),
            VoxRoute::Base(_) => None,
        };
        let source = inputs.source(p)?.clone();
        let voice = inputs.voice(p, project, b)?.map(|(name, signature)| (p.voices_dir.clone(), name, signature));
        Ok(Some(Self::Vox { source, route, _weights: weights, voice, reference: Default::default() }))
    }

    fn tag(&self) -> String {
        match self {
            Self::Host(host) => host.tag(),
            Self::Vox { route, .. } => vox_tag(route),
        }
    }

    fn verify(&self, id: &str, preset: Option<String>, tag: &str) -> Result<(), String> {
        match self {
            Self::Host(host) => host.verify(id, preset, tag),
            Self::Vox { route, voice, reference, .. } => {
                crate::jobs::check_cancelled()?;
                if id != VOXCPM || preset.is_some() || tag != self.tag() {
                    return Err(t!("render-model-changed"));
                }
                route.verify()?;
                if let Some((dir, name, expected)) = voice {
                    if vox_voice(dir, name)? != *expected {
                        return Err(t!("render-model-changed"));
                    }
                }
                if let Some((path, digest)) = reference.get() {
                    if vox_digest(path)? != *digest {
                        return Err(t!("render-model-changed"));
                    }
                }
                crate::jobs::check_cancelled()
            }
        }
    }
}

struct KeyBatch<'a> {
    generation: u64,
    normalization: String,
    indexed_preparations: Option<std::sync::Arc<IndexedPreparations>>,
    paths: &'a SpeechPaths,
    project: &'a SpeechProject,
    compiled: std::sync::Arc<crate::text::pron_dict::Compiled>,
    legacy_projections: std::cell::RefCell<std::collections::HashMap<LegacyProjection, std::sync::Arc<str>>>,
    candidate_hashes: std::collections::HashMap<usize, blake3::Hash>,
    sources: std::collections::HashMap<&'a str, (&'a Block, &'a Take)>,
    stress_model: std::cell::OnceCell<Option<String>>,
    limit: f64,
    tags: BTreeMap<(String, Option<String>), crate::speech::preparation::VoiceTag>,
    engines: BTreeMap<String, String>,
    vox: VoxInputs<'a>,
    providers: BTreeMap<String, Result<CloudVoice, String>>,
}

impl<'a> KeyBatch<'a> {
    fn render_generation(&self, b: &Block) -> Result<Option<std::rc::Rc<crate::voices::VoiceGeneration>>, String> {
        if b.match_previous.is_some() { return Ok(None); }
        let engine = self.project.engine_of(b);
        let Some(name) = self.project.voice_of(b) else { return Ok(None) };
        if crate::engines::is_cloud(engine) || preset_of(engine, Some(&name)).is_some()
            || crate::engines::get(engine).is_none_or(|manifest| manifest.clone == "none")
        {
            return Ok(None);
        }
        if !sp::comparison_replaces_reference(self.project, b)
            && (b.own_ref.as_ref().is_some_and(|r| !r.file.is_empty())
                || (crate::engines::get(engine).is_some_and(|m| m.continuation)
                    && self.sources.get(b.id.as_str()).is_some_and(|(_, t)| {
                        t.duration > 0.5 && t.duration <= reference_limit_for(self.paths, engine) + 0.5
                    })))
        {
            return Ok(None);
        }
        let generation = if engine == VOXCPM {
            self.vox.generations.get(&name).cloned()
        } else {
            self.tags.get(&(engine.to_string(), Some(name.clone()))).and_then(|tag| tag.generation.clone())
        }.ok_or_else(|| t!("voice-missing", name = name.clone()))?;
        Ok(Some(generation))
    }

    fn prepared(paths: &'a SpeechPaths, project: &'a SpeechProject, higgs: Option<&tts_host::RenderSnapshot>) -> Result<Self, String> {
        let mut batch = Self::new(paths, project)?;
        if let Some(selected) = higgs {
            batch.engines.insert("higgs".into(), selected.tag());
        }
        Ok(batch)
    }

    fn new(paths: &'a SpeechPaths, project: &'a SpeechProject) -> Result<Self, String> {
        let mut batch = Self::without_sources(paths, project)?;
        batch.index_sources();
        Ok(batch)
    }

    fn index_sources(&mut self) {
        #[cfg(test)]
        batch_tests::QC_CONTINUATION_BUILDS.set(batch_tests::QC_CONTINUATION_BUILDS.get() + 1);
        self.sources = sp::continuation_index(self.project);
    }

    fn without_sources(paths: &'a SpeechPaths, project: &'a SpeechProject) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        // Admission precedes both the dictionary read and the whole-book continuation walk.
        static ADMISSION: AtomicU64 = AtomicU64::new(1);
        let generation = ADMISSION.fetch_add(1, Ordering::Relaxed);
        let compiled = crate::text::pron_dict::compiled_with_global(&paths.repo_root, &project.dictionary)?;
        Ok(Self {
            generation,
            normalization: String::new(),
            indexed_preparations: None,
            paths,
            project,
            compiled,
            legacy_projections: Default::default(),
            candidate_hashes: Default::default(),
            sources: Default::default(),
            stress_model: std::cell::OnceCell::new(),
            limit: ref_limit(&paths.models_root),
            tags: BTreeMap::new(),
            engines: BTreeMap::new(),
            vox: VoxInputs {
                book: Some(project),
                ..Default::default()
            },
            providers: BTreeMap::new(),
        })
    }

    fn key(&mut self, b: &Block, cache: Option<(&BlockKeys, &mut BlockKeys)>) -> String {
        self.identity(b, cache).into_selected()
    }

    fn identity(&mut self, b: &Block, cache: Option<(&BlockKeys, &mut BlockKeys)>) -> KeyIdentity {
        let active = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n));
        self.identity_with_active(b, active, cache).0
    }

    fn key_with_active(&mut self, b: &Block, active: Option<&Take>, cache: Option<(&BlockKeys, &mut BlockKeys)>) -> (String, bool) {
        let (identity, silent) = self.identity_with_active(b, active, cache);
        (identity.into_selected(), silent)
    }

    fn identity_with_active(&mut self, b: &Block, active: Option<&Take>, cache: Option<(&BlockKeys, &mut BlockKeys)>) -> (KeyIdentity, bool) {
        let (p, project) = (self.paths, self.project);
        let own = project.engine_of(b);
        if let Err(reason) = project.checked_params(b) {
            tracing::warn!("invalid synthesis parameters: {reason}");
            return (KeyIdentity { render: invalid_key(b), legacy: None }, false);
        }
        let cloud = crate::engines::is_cloud(own);
        let voice = if cloud {
            let Ok(provider) = self.providers.entry(own.into()).or_insert_with(|| CloudVoice::resolve(p, project, own)) else {
                return (KeyIdentity { render: invalid_key(b), legacy: None }, false);
            };
            self.engines.entry(own.into()).or_insert_with(|| provider.tag(project, own));
            provider.voice.clone()
        } else {
            project.voice_of(b)
        };
        let vox_signature = if own == VOXCPM {
            let Ok(source) = self.vox.route(p, project, b) else {
                return (KeyIdentity { render: invalid_key(b), legacy: None }, false);
            };
            self.engines.insert(own.into(), vox_tag(source));
            match self.vox.voice(p, project, b) {
                Ok(voice) => voice.map(|(_, signature)| signature),
                Err(error) => {
                    tracing::warn!("VoxCPM2: {error}");
                    return (KeyIdentity { render: invalid_key(b), legacy: None }, false);
                }
            }
        } else { None };
        let engine = self.engines.entry(own.to_string()).or_insert_with(|| engine_tag(p, project, own));
        use crate::speech::preparation::VoiceTag;
        let tag = self.tags.entry((own.to_string(), voice.clone())).or_insert_with(|| match preset_of(own, voice.as_deref()) {
            Some(preset) => VoiceTag::preset(preset),
            None if cloud || own == VOXCPM => VoiceTag::read(&p.voices_dir, None),
            None => {
                let mut tag = VoiceTag::read(&p.voices_dir, voice.as_deref());
                if let Some(generation) = &tag.generation {
                    tag.current.push('\0');
                    tag.current.push_str(generation.revision());
                }
                tag
            }
        });
        let stress = sp::stress_applies(project, b, &b.text);
        let opts = prep_opts(p, project, project.lang_of(b), own, voice.as_deref(), &[], stress);
        let model = if opts.uses_stress_model(&b.text) {
            self.stress_model.get_or_init(|| {
                let model = crate::engines::stress::model_tag(&p.models_root);
                // RUAccent names tiny2 even when neither model is installed.
                if model == "tiny2" {
                    let tiny = p.models_root.join("ruaccent/nn/nn_omograph/tiny2");
                    if !tiny.join("model.onnx").is_file() || !tiny.join("tokenizer.json").is_file() {
                        return None;
                    }
                }
                Some(model)
            }).as_deref()
        } else {
            None
        };
        let profiled_preset = project.params_of(b).model_profile.is_some() && render_preset(project, b).is_some();
        let source = if cloud || own == VOXCPM || profiled_preset { None } else { self.sources.get(b.id.as_str()).copied() };
        let mut without_ref;
        let b = if (cloud || profiled_preset) && b.own_ref.is_some() {
            without_ref = b.clone();
            without_ref.own_ref = None;
            &without_ref
        } else {
            b
        };
        let independent = b.match_previous.is_some() || !cloud && !sp::comparison_replaces_reference(project, b)
            && (b.own_ref.as_ref().is_some_and(|r| !r.file.is_empty())
                || (crate::engines::get(own).is_some_and(|m| m.continuation)
                    && source.is_some_and(|(_, t)| t.duration > 0.5 && t.duration <= self.limit + 0.5)));
        let voice_signature = if independent { "base" } else { vox_signature.as_ref().unwrap_or(&tag.current) };
        let indexed = |prep: &str| sp::indexed_key(project, b, voice_signature, engine, self.limit, prep, source);
        if project.settings.drama_ipa_mode.is_some() {
            let render = match crate::speech::drama_ipa::Input::for_block(project, b) {
                Ok(input) => indexed(&format!("drama-ru-fixture/2|{:?}|{}|{}", input.mode, input.id, input.engine_text)),
                Err(_) => invalid_key(b),
            };
            return (KeyIdentity { render, legacy: None }, false);
        }
        let adapter = adapter_revision(own);
        let caching = cache.is_some();
        let dictionary = self.compiled.content_key();
        let lang = std::cell::OnceCell::new();
        let scope = || crate::text::pron_dict::Scope {
            engine: own,
            lang: lang.get_or_init(|| crate::text::prep::block_lang(&b.text, opts.lang)).as_str(),
            voice: voice.as_deref(),
        };
        // Keep ordered, scoped evidence, not a strong reference to each historical compilation.
        let mut candidate_key = || {
            let mut hash = None;
            for i in self.compiled.candidates(&b.text) {
                let entry = &self.compiled.slots[i].entry;
                if entry.applies(&scope()) {
                    // Rules without an index word can be candidates for every block in a chapter.
                    let digest = self.candidate_hashes.entry(i).or_insert_with(|| {
                        blake3::hash(&serde_json::to_vec(entry).expect("serializable dictionary entry"))
                    });
                    hash.get_or_insert_with(blake3::Hasher::new).update(digest.as_bytes());
                }
            }
            hash.map(|h| h.finalize())
        };
        let dictionary_output = || {
            let text = speech_text::ssml::to_markup(&b.text).0;
            let applied = crate::text::pron_dict::apply_compiled(&text, &self.compiled, &scope(), false);
            (!applied.hits.is_empty()).then(|| blake3::hash(applied.text.as_bytes()))
        };
        // The historical fingerprint describes raw matches. A render also depends on
        // dictionary matches exposed by SSML and on the normalization groups that
        // actually change this block. Keep that projection separate from the V1 key:
        // it may change even when the raw candidates, and hence the cached key, do not.
        let projected_key = |prep: &str| {
            let rules = opts.rules();
            let switches = rules.normalize && !rules.normalize_off.is_empty();
            if !switches && !b.text.contains('<') { return None; }
            let draft = crate::text::prep::prepare_compiled(&b.text, &rules, &self.compiled);
            let has_substitutions = b.text.contains('<')
                && draft.prepared.steps.iter().any(|step| step.layer == "dictionary");
            if !has_substitutions {
                if !switches || draft.lang != "ru" { return None; }
                let defaults = crate::text::prep::Opts { normalize_off: &[], ..rules };
                if draft.prepared.text == crate::text::prep::prepare_compiled(&b.text, &defaults, &self.compiled).prepared.text {
                    return None;
                }
            }
            let digest = blake3::hash(draft.prepared.text.as_bytes());
            Some(indexed(&format!("{prep}|spoken-v1:{digest}")))
        };
        let compute = |candidates| {
            #[cfg(test)]
            batch_tests::COMPUTATIONS.set(batch_tests::COMPUTATIONS.get() + 1);
            let mut prep = preparation::fingerprint_compiled(&b.text, &opts, model, &self.compiled);
            if !adapter.is_empty() {
                prep.push('|');
                prep.push_str(adapter);
            }
            let mut output = None;
            let drama = (own == crate::engines::models::DRAMA_TTS).then(|| {
                let draft = drama_draft(&b.text, &opts.rules(), &self.compiled);
                let normalized = draft.prepared.steps.iter().any(|step| step.layer == "normalizer");
                if caching && draft.prepared.steps.iter().any(|step| step.layer == "dictionary") {
                    // Compare the dictionary layer before normalization, including newly exposed free segments.
                    output = if normalized { dictionary_output() } else { Some(blake3::hash(draft.prepared.text.as_bytes())) };
                }
                let spoken = draft.finish(stx::adapter(own)).engine_text;
                if drama_speech_changed(&spoken, normalized, &b.text, &opts, &self.compiled) {
                    prep.push_str("|drama3-spoken-parentheses");
                }
                spoken
            });
            let current = indexed(&prep);
            let projection = std::sync::OnceLock::new();
            if let Some(spoken) = &drama {
                if active.is_some_and(|take| take.key != current && take.key.len() == 20 && take.spoken_text.is_some()) {
                    projection.get_or_init(|| (request_words(spoken), output));
                }
            }
            PreparedKey {
                dictionary,
                candidates,
                drama_output: output,
                current,
                projected: projected_key(&prep),
                fingerprint: prep,
                projection,
                drama_silent: drama.as_deref().is_some_and(sp::says_nothing),
            }
        };
        // Cache preparation, not the compatibility verdict: even a hit must check today's selected take and file time.
        let identity = |prepared: &PreparedKey| {
            let render = prepared.projected.as_ref().unwrap_or(&prepared.current);
            let render_only = || KeyIdentity { render: render.clone(), legacy: None };
            if own == speech_engines::catalog::MAT3 || own == VOXCPM || b.match_previous.is_some() || project.params_of(b).model_profile.is_some() {
                return render_only();
            }
            let Some(take) = active else { return render_only() };
            if &take.key == render || take.key.len() != 20 { return render_only() }
            // Unversioned recordings predate synthesis metadata. Keep their recorded
            // selection for manual review, never reuse that identity for new renders.
            if take.key == prepared.current && take.engine.is_empty() && take.origin.is_none()
                && take.source.is_empty() && take.text == b.text && !take.file.is_empty()
            {
                return KeyIdentity { render: render.clone(), legacy: Some(take.key.clone()) };
            }
            let recorded = take.key_recording.as_ref().or(take.metadata_recording.as_ref()).or_else(|| match &take.origin {
                Some(sp::TakeOrigin::Rendered { voice: sp::VoiceOrigin::Library { audio_revision, .. }, .. }) => Some(audio_revision),
                _ => None,
            });
            if !independent && recorded.is_some_and(|revision| tag.generation.as_ref().is_none_or(|voice| voice.revision() != revision)) {
                return render_only();
            }
            if let Some(previous) = &tag.previous {
                let historical = sp::indexed_key(project, b, previous, engine, self.limit, &prepared.fingerprint, source);
                if take.key == historical && legacy_take_matches(project, b, take, engine, voice.as_deref())
                {
                    return KeyIdentity { render: render.clone(), legacy: Some(historical) };
                }
            }
            let own_ref = b.own_ref.as_ref().is_some_and(|r| !r.file.is_empty());
            let Some(legacy_tag) = tag.legacy(take.created, own_ref) else { return render_only() };
            let legacy = sp::indexed_key_v1(project, b, legacy_tag, engine, self.limit, &prepared.fingerprint, source);
            if take.key != legacy || !legacy_take_matches(project, b, take, engine, voice.as_deref()) {
                return render_only();
            }
            if let Some(words) = &take.spoken_text {
                let (projected, _) = prepared.projection.get_or_init(|| {
                    #[cfg(test)]
                    batch_tests::V1_PROJECTIONS.set(batch_tests::V1_PROJECTIONS.get() + 1);
                    let draft = crate::text::prep::prepare_compiled(&b.text, &opts.rules(), &self.compiled);
                    let output = if !caching || !draft.prepared.steps.iter().any(|step| step.layer == "dictionary") {
                        None
                    } else if draft.prepared.steps.iter().any(|step| step.layer == "normalizer") {
                        dictionary_output()
                    } else {
                        Some(blake3::hash(draft.prepared.text.as_bytes()))
                    };
                    (projected_words(&draft.prepared.text, &draft.lang, own), output)
                });
                if words != projected {
                    return render_only();
                }
            }
            KeyIdentity { render: render.clone(), legacy: Some(legacy) }
        };
        let Some((known, stored)) = cache else {
            let prepared = compute(None);
            return (identity(&prepared), prepared.drama_silent);
        };
        // The base includes the effective reference but trims text; anchored rules see the original whitespace.
        let base = indexed("");
        let inputs = format!("{base}\u{1f}{own:?}\u{1f}{voice:?}\u{1f}{model:?}\u{1f}{adapter}\u{1f}{}\u{1f}{}", self.normalization, b.text);
        let window = known.get(&b.id).filter(|entry| entry.0 == inputs);
        let bound = self.indexed_preparations.as_ref().and_then(|map| map.get(&b.id))
            .map(|(_, entry)| entry).filter(|entry| entry.0 == inputs);
        let prepared = match bound.filter(|entry| entry.1.dictionary == dictionary).or(window).or(bound) {
            Some(entry) if entry.1.dictionary == dictionary => {
                stored.insert(b.id.clone(), entry.clone());
                return (identity(&entry.1), entry.1.drama_silent);
            }
            Some(entry) => {
                let cached = &entry.1;
                let candidates = candidate_key();
                let check_output = own == crate::engines::models::DRAMA_TTS
                    && (cached.drama_output.is_some() || b.text.contains(['<', '[']));
                if candidates != cached.candidates || (check_output && dictionary_output() != cached.drama_output) {
                    compute(candidates)
                } else {
                    // Markup or an earlier substitution can expose rules absent from the raw candidate list.
                    let projection = std::sync::OnceLock::new();
                    if let Some((words, output)) = cached.projection.get() {
                        if own == crate::engines::models::DRAMA_TTS
                            || (output.is_none() && !b.text.contains(['<', '[']))
                            || dictionary_output() == *output
                        {
                            projection.get_or_init(|| (words.clone(), *output));
                        }
                    }
                    PreparedKey {
                        dictionary, candidates, drama_output: cached.drama_output,
                        current: cached.current.clone(), projected: projected_key(&cached.fingerprint),
                        fingerprint: cached.fingerprint.clone(),
                        projection, drama_silent: cached.drama_silent,
                    }
                }
            }
            None => compute(candidate_key()),
        };
        let result = (identity(&prepared), prepared.drama_silent);
        stored.insert(b.id.clone(), std::sync::Arc::new((inputs, prepared)));
        result
    }
}

fn legacy_take_matches(project: &SpeechProject, b: &Block, take: &Take, engine: &str, voice: Option<&str>) -> bool {
    use crate::engines::supertonic;

    let own = project.engine_of(b);
    if take.text != b.text || take.direction.trim() != b.direction.trim()
        || take.spoken_lang.as_ref().is_some_and(|lang| *lang != take_language(project, b))
    {
        return false;
    }
    if take.source == "own" {
        return b.own_ref.is_some() && take.engine == own && take.voice == voice.unwrap_or_default();
    }
    if crate::engines::is_cloud(own) {
        return match own {
            "google" | "openrouter" => engine == format!("{}:{}", take.engine, take.voice),
            _ => {
                let settings = &project.settings;
                let name = voice.unwrap_or_default();
                take.engine == format!("{own}:{}", settings.cloud_model.trim()) && take.voice == name
            }
        };
    }
    if take.engine != engine {
        return false;
    }
    let preset = match voice {
        Some(_) => preset_of(own, voice),
        None => crate::engines::get(own).and_then(|e| e.presets.first().map(|p| p.id)),
    };
    let voice_matches = match b.own_ref.as_ref().filter(|r| preset.is_none() && !r.file.is_empty()) {
        Some(r) => take.voice == format!("ref:{}", r.file),
        None => take.voice == preset.or(voice).unwrap_or_default(),
    };
    let params = take_params(project.params_of(b), take.n);
    if !voice_matches || (params.seed_mode != "random" && take.seed != params.seed) {
        return false;
    }
    if own == supertonic::ENGINE {
        // native_speed records cue acceleration relative to the base speed, not the requested speed.
        return params.steps == supertonic::DEFAULT_STEPS && params.speed == supertonic::DEFAULT_SPEED;
    }
    take.temperature == params.temperature && take.top_k == params.top_k
        && take.top_p == params.top_p && take.max_tokens == params.max_tokens
}

fn drama_draft(text: &str, rules: &crate::text::prep::Opts, compiled: &crate::text::pron_dict::Compiled) -> crate::text::prep::Draft {
    #[cfg(test)]
    batch_tests::DRAMA_DRAFTS.set(batch_tests::DRAMA_DRAFTS.get() + 1);
    crate::text::prep::prepare_compiled(text, rules, compiled)
}

fn drama_speech_changed(spoken: &str, normalized: bool, text: &str, opts: &preparation::Opts, compiled: &crate::text::pron_dict::Compiled) -> bool {
    fn parentheticals(text: &str) -> impl Iterator<Item = &str> {
        static PAIRS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"\(([^()（）]+)\)|（([^()（）]+)）").expect("paired Drama parentheses")
        });
        PAIRS.captures_iter(text).map(|pair| {
            let (_, [words]) = pair.extract();
            words
        })
    }

    if !spoken.contains(['(', '（']) {
        return false;
    }

    // The old rule removed at most 60 characters, but letters introduced by spelling
    // out a number did not turn it into a remark. Compare each surviving pair separately.
    let original = normalized.then(|| {
        let mut rules = opts.rules();
        rules.normalize = false;
        drama_draft(text, &rules, compiled)
            .finish(speech_engines::prepare::adapter(opts.engine))
            .engine_text
    });
    let authored = original.as_deref().unwrap_or(spoken);
    let mut pairs = parentheticals(spoken).zip(parentheticals(authored));
    pairs.any(|(now, before)| now.chars().count() <= 60 && before.chars().any(char::is_alphabetic))
}

pub(crate) fn keys_checked(p: &SpeechPaths, project: &SpeechProject) -> Result<BTreeMap<String, String>, String> {
    keys_with_higgs(p, project, &mut None)
}

// A voice name can change between two passes. The model that made the audio cannot.
pub(crate) fn keys_with_higgs(
    p: &SpeechPaths, project: &SpeechProject, higgs: &mut Option<String>,
) -> Result<BTreeMap<String, String>, String> {
    let _pass = crate::voices::voxcpm_profile::render_pass();
    let mut batch = KeyBatch::new(p, project)?;
    if let Some(tag) = higgs.as_ref() {
        batch.engines.insert("higgs".into(), tag.clone());
    }
    let mut keys = BTreeMap::new();
    for b in project.blocks() {
        project.checked_params(b)?;
        keys.insert(b.id.clone(), batch.key(b, None));
    }
    *higgs = batch.engines.remove("higgs");
    Ok(keys)
}

pub(crate) fn block_identity(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<KeyIdentity, String> {
    prepared_identity(p, project, b, None)
}

fn prepared_identity(
    p: &SpeechPaths, project: &SpeechProject, b: &Block, higgs: Option<&tts_host::RenderSnapshot>,
) -> Result<KeyIdentity, String> {
    verify_higgs(higgs, project, b)?;
    project.checked_params(b)?;
    let mut batch = KeyBatch::prepared(p, project, higgs)?;
    if project.engine_of(b) == VOXCPM {
        batch.vox.route(p, project, b)?;
        batch.vox.voice(p, project, b)?;
    }
    Ok(batch.identity(b, None))
}

fn block_key(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<String, String> {
    block_identity(p, project, b).map(KeyIdentity::into_selected)
}

fn render_preset(project: &SpeechProject, b: &Block) -> Option<String> {
    let engine = project.engine_of(b);
    match project.voice_of(b) {
        Some(voice) => preset_of(engine, Some(&voice)).map(str::to_owned),
        None => crate::engines::get(engine)?.presets.first().map(|p| p.id.to_string()),
    }
}

// Capture before the first key lookup. Recomputing a key can replace the job's
// cached observer; it must not replace the observer of an already planned render.
type HiggsPlan = Result<tts_host::RenderSnapshot, String>;

fn plan_higgs(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Option<HiggsPlan> {
    (project.engine_of(b) == "higgs").then(|| {
        tts_host::RenderSnapshot::capture(&p.models_root, "higgs", render_preset(project, b))?
            .ok_or_else(|| t!("render-model-changed"))
    })
}

fn verify_higgs(selected: Option<&tts_host::RenderSnapshot>, project: &SpeechProject, b: &Block) -> Result<(), String> {
    if let Some(selected) = selected {
        selected.verify(project.engine_of(b), render_preset(project, b), &selected.tag())?;
    }
    Ok(())
}

pub(crate) fn prepare_attempt(
    p: &SpeechPaths,
    project: &SpeechProject,
    b: &Block,
) -> Result<(KeyIdentity, Result<Option<JobSnapshot>, String>), String> {
    let mut batch = KeyBatch::new(p, project)?;
    let attempt = batch.attempt_identity(b);
    if project.engine_of(b) == VOXCPM {
        attempt.1.as_ref().map_err(Clone::clone)?;
    }
    Ok(attempt)
}

fn attempt_key(p: &SpeechPaths, project: &SpeechProject, b: &Block) -> Result<(String, Result<Option<JobSnapshot>, String>), String> {
    prepare_attempt(p, project, b).map(|(identity, snapshot)| (identity.into_selected(), snapshot))
}

impl KeyBatch<'_> {
    fn attempt_identity(&mut self, b: &Block) -> (KeyIdentity, Result<Option<JobSnapshot>, String>) {
        let own = self.project.engine_of(b);
        let snapshot = JobSnapshot::capture(self.paths, self.project, b, &mut self.vox);
        // A ready or approved block can still be skipped when the weights are offline.
        if let Ok(Some(selected)) = &snapshot {
            self.engines.insert(own.into(), selected.tag());
        }
        (self.identity(b, None), snapshot)
    }

    fn attempt_key(&mut self, b: &Block) -> (String, Result<Option<JobSnapshot>, String>) {
        let (identity, snapshot) = self.attempt_identity(b);
        (identity.into_selected(), snapshot)
    }
}

fn job_identities(
    p: &SpeechPaths,
    project: &SpeechProject,
    ids: &std::collections::HashSet<&str>,
) -> Result<BTreeMap<String, KeyIdentity>, String> {
    let mut batch = KeyBatch::new(p, project)?;
    Ok(project
        .blocks()
        .filter(|b| ids.contains(b.id.as_str()))
        .map(|b| (b.id.clone(), batch.identity(b, None)))
        .collect())
}

pub(crate) fn job_keys(
    p: &SpeechPaths,
    project: &SpeechProject,
    ids: &std::collections::HashSet<&str>,
    select: fn(KeyIdentity) -> String,
) -> Result<BTreeMap<String, String>, String> {
    Ok(job_identities(p, project, ids)?
        .into_iter()
        .map(|(id, identity)| (id, select(identity)))
        .collect())
}

fn selected_keys(
    p: &SpeechPaths,
    project: &SpeechProject,
    ids: &std::collections::HashSet<&str>,
) -> Result<BTreeMap<String, String>, String> {
    job_keys(p, project, ids, KeyIdentity::into_selected)
}

fn invalid_key(b: &Block) -> String {
    let mut marker = String::from("!dictionary-error");
    while b.takes.iter().any(|take| take.key == marker) {
        marker.push('!');
    }
    marker
}

fn invalid_keys(project: &SpeechProject) -> BTreeMap<String, String> {
    eprintln!("speech: synthesis keys unavailable: dictionary read or validation failed");
    project.blocks().map(|b| (b.id.clone(), invalid_key(b))).collect()
}

/// Ключи синтеза всех блоков проекта при нынешних голосах и настройках.
pub fn keys(p: &SpeechPaths, project: &SpeechProject) -> BTreeMap<String, String> {
    keys_checked(p, project).unwrap_or_else(|_| invalid_keys(project))
}

/// The synthesis key this block would have if its text were `text`, everything else of the project kept as it is. A
/// fragment or an imported recording is written keyed for the corrected text before the block holds that text, so a
/// failed write cannot leave a corrected script beside a take of the old one.
pub(crate) fn key_for_text(p: &SpeechPaths, project: &SpeechProject, b: &Block, text: &str) -> String {
    let mut probe = b.clone();
    probe.text = text.to_string();
    probe.active = None;
    block_key(p, project, &probe).unwrap_or_else(|error| {
        eprintln!("speech: synthesis key unavailable: {error}");
        invalid_key(b)
    })
}

/// Ревизия того, что движок делает с фразой после подготовки: адаптер снимает разметку, которой движок не понимает.
/// Он меняет звучание, не меняя отпечатка подготовки, поэтому ревизия входит в ключ синтеза и отменяет дубли,
/// озвученные по прежним правилам; у движков, чей адаптер не менялся, она пуста — их ключи остаются прежними.
fn adapter_revision(engine: &str) -> &'static str {
    match engine {
        // Drama 3: ремарка в скобках — указание, а не речь; до этой ревизии она читалась как слова.
        crate::engines::models::DRAMA_TTS => "drama3-remark-v1",
        _ => "",
    }
}

#[derive(Default)]
struct KeyCache {
    blocks: std::sync::Arc<BlockKeys>,
    index: Option<std::sync::Arc<CheckIndex>>,
    window: u64,
    layout: u64,
    // A window has neither a revision nor guaranteed coverage. Its input may predate
    // the indexed snapshot, so retain the last bound Arc for each selected ID.
    selected: std::sync::Arc<IndexedPreparations>,
}

/// How many projects keep their keys: the window walks a handful of books in a row.
const KEYS_CACHE_PROJECTS: usize = 4;

type KeyLru = std::sync::Mutex<Vec<(String, KeyCache)>>;
static KEY_CACHE: KeyLru = std::sync::Mutex::new(Vec::new());

/// Keeps the answer just read and forgets the one read longest ago. The newest answer must stay: a fifth project that
/// pushed itself out at once would walk all its blocks on every read again.
fn remember_keys(cache: &mut Vec<(String, KeyCache)>, id: String, entry: KeyCache) -> Option<(String, KeyCache)> {
    let replaced = cache.iter().position(|(key, _)| *key == id).map(|at| cache.remove(at));
    cache.push((id, entry));
    if cache.len() > KEYS_CACHE_PROJECTS { Some(cache.remove(0)) } else { replaced }
}

pub(super) fn stale_matches(
    p: &SpeechPaths, pid: &str, project: &SpeechProject, keys: &BTreeMap<String, String>,
) -> std::collections::HashSet<String> {
    let mut sources = alignment::SourceRead::default();
    project.blocks().filter(|b| b.match_previous.is_some() && sources.stale(p, pid, project, b, &keys[&b.id]))
        .map(|b| b.id.clone()).collect()
}

/// Keys for the window: a book of thousands of blocks usually changes a phrase at a time.
pub fn keys_cached(p: &SpeechPaths, project: &SpeechProject) -> BTreeMap<String, String> {
    keys_cached_in(p, project, &KEY_CACHE)
}

fn keys_cached_in(p: &SpeechPaths, project: &SpeechProject, lru: &KeyLru) -> BTreeMap<String, String> {
    let _pass = crate::voices::voxcpm_profile::render_pass();
    let Ok(mut batch) = KeyBatch::new(p, project) else { return invalid_keys(project) };
    with_cached_preparation(&mut batch, lru, false, |batch, known, stored, _| {
        let mut out = BTreeMap::new();
        for b in project.blocks() {
            out.insert(b.id.clone(), batch.key(b, Some((known, stored))));
        }
        out
    })
}

fn book_identity(paths: &SpeechPaths, project: &SpeechProject) -> String {
    // The window has no pid. Chapter identity separates books created under the same name in one second.
    let chapter = project.chapters.first().map(|c| &c.id);
    format!("{:?}", (&paths.workspace, &project.kind, project.created, &project.name, &project.key, chapter))
}

fn with_cached_preparation<'a, T>(
    batch: &mut KeyBatch<'a>, lru: &KeyLru, selective: bool,
    read: impl FnOnce(&mut KeyBatch<'a>, &BlockKeys, &mut BlockKeys, &mut Option<std::sync::Arc<CheckIndex>>) -> T,
) -> T {
    use std::sync::Arc;

    let id = book_identity(batch.paths, batch.project);
    let settings = &batch.project.settings;
    batch.normalization = serde_json::to_string(&(settings.normalize, &settings.normalize_off))
        .expect("serializable normalization settings");
    // Readers retain the same immutable book while they compute their own answers outside the LRU lock.
    let generation = batch.generation;
    let (known, mut index) = {
        let cache = lru.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match cache.iter().find(|(key, _)| *key == id) {
            Some((_, entry)) => {
                batch.indexed_preparations = Some(entry.selected.clone());
                (entry.blocks.clone(), entry.index.clone())
            }
            None => (Arc::default(), None),
        }
    };
    let mut stored = BlockKeys::new();
    let out = read(batch, &known, &mut stored, &mut index);
    batch.indexed_preparations = None;
    drop(known);
    let mut cache = lru.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let current = cache.iter().position(|(key, _)| *key == id);
    let mut newer_revision = false;
    if selective {
        if let (Some(published), Some(incoming)) = (current.and_then(|at| cache[at].1.index.as_ref()), index.as_ref()) {
            if published.pid == incoming.pid {
                if published.revision > incoming.revision {
                    return out;
                }
                newer_revision = incoming.revision > published.revision;
            }
        }
    }
    let mut entry = current.map(|at| cache.remove(at).1).unwrap_or_default();
    if selective && (newer_revision || generation > entry.layout) {
        if let Some(layout) = index {
            let changed = entry.index.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &layout));
            if changed {
                Arc::make_mut(&mut entry.selected).retain(|id, _| layout.by_id.contains_key(id));
            }
            if generation > entry.window && (entry.window > entry.layout || changed) {
                if entry.blocks.keys().any(|id| !layout.by_id.contains_key(id)) {
                    Arc::make_mut(&mut entry.blocks).retain(|id, _| layout.by_id.contains_key(id));
                }
            }
            entry.layout = entry.layout.max(generation);
            entry.index = Some(layout);
        }
    }
    if selective || generation > entry.window {
        if !newer_revision && entry.layout > generation {
            let layout = entry.index.as_ref().expect("published QC layout");
            stored.retain(|id, _| layout.by_id.contains_key(id));
        }
        if selective {
            for (id, prepared) in stored {
                if !newer_revision && entry.selected.get(&id).is_some_and(|(stamp, _)| *stamp > generation) {
                    continue;
                }
                if entry.index.is_some() {
                    Arc::make_mut(&mut entry.selected).insert(id.clone(), (generation.max(entry.layout), prepared.clone()));
                }
                if generation > entry.window && entry.blocks.get(&id).is_none_or(|old| !Arc::ptr_eq(old, &prepared)) {
                    Arc::make_mut(&mut entry.blocks).insert(id, prepared);
                }
            }
        } else {
            for (id, (stamp, prepared)) in entry.selected.iter() {
                if *stamp > generation {
                    stored.insert(id.clone(), prepared.clone());
                }
            }
            if let Some(layout) = &entry.index {
                // Project-list reads omit unvoiced and approved blocks without deleting them.
                for (id, prepared) in entry.blocks.iter() {
                    if layout.by_id.contains_key(id) && !stored.contains_key(id) {
                        stored.insert(id.clone(), prepared.clone());
                    }
                }
            }
            entry.window = generation;
            entry.blocks = Arc::new(stored);
        }
    }
    let _displaced = remember_keys(&mut cache, id, entry);
    drop(cache);
    out
}

#[cfg(test)]
mod batch_tests {
    use super::*;
    use crate::text::{prep, pron_dict::{self, Entry}};
    use std::fs;

    thread_local! {
        pub(super) static COMPUTATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static V1_PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static DRAMA_DRAFTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_LAYOUT_BLOCKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_LAYOUT_TAKES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_CONTINUATION_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_CAPTURES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_NORM_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_DOCUMENT_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_DOCUMENT_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_SIDECAR_ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_LEGACY_PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_TARGET_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_DICT_VALIDATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_GLOBAL_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_TAKE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static QC_TAKE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn counted<T>(expected: usize, read: impl FnOnce() -> T) -> T {
        COMPUTATIONS.set(0);
        let result = read();
        assert_eq!(COMPUTATIONS.get(), expected);
        result
    }

    fn paths(root: &Path) -> SpeechPaths {
        SpeechPaths {
            repo_root: root.into(),
            workspace: root.join("workspace"),
            voices_dir: root.join("voices"),
            models_root: root.join("models"),
        }
    }

    fn rule(id: &str, find: &str, say: &str) -> Entry {
        Entry { id: id.into(), find: find.into(), say: say.into(), ..Default::default() }
    }

    fn checked(p: &SpeechPaths, project: &SpeechProject) -> BTreeMap<String, String> {
        let all = keys_checked(p, project).unwrap();
        assert_eq!(all.len(), project.blocks().count());
        assert_eq!(keys(p, project), all);
        assert_eq!(keys_cached(p, project), all);
        let ids = project.blocks().map(|b| b.id.as_str()).collect();
        assert_eq!(selected_keys(p, project, &ids).unwrap(), all);
        for b in project.blocks() {
            let key = &all[&b.id];
            assert_eq!(key.len(), 20);
            assert!(key.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
            assert_eq!(&block_key(p, project, b).unwrap(), key);
            assert_eq!(&key_for_text(p, project, b, &b.text), key);
        }
        all
    }

    fn reference(p: &SpeechPaths, project: &SpeechProject, b: &Block, fingerprint: &str) -> String {
        let voice = crate::speech::voice_tag(&p.voices_dir, project.voice_of(b).as_deref());
        let engine = engine_tag(p, project, project.engine_of(b));
        sp::synth_key(project, b, &voice, &engine, ref_limit(&p.models_root), fingerprint)
    }

    fn checked_plain(p: &SpeechPaths, project: &SpeechProject, entries: &[Entry]) -> BTreeMap<String, String> {
        assert!(!project.settings.auto_stress);
        let all = checked(p, project);
        for b in project.blocks() {
            let voice = project.voice_of(b);
            let opts = prep_opts(p, project, project.lang_of(b), project.engine_of(b), voice.as_deref(), entries, false);
            let fingerprint = prep::fingerprint(&b.text, &opts.rules(), None);
            assert_eq!(all[&b.id], reference(p, project, b, &fingerprint));
        }
        all
    }

    #[test]
    fn mixed_book_rechecks_the_selected_recording_and_reference_without_rewriting_either() {
        use std::time::{Duration, UNIX_EPOCH};

        const SECOND: u64 = 1_700_000_000;
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let dir = takes_dir(&p, &pid);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&p.voices_dir).unwrap();
        let audio = p.voices_dir.join("Anna.wav");
        let transcript = p.voices_dir.join("Anna.txt");
        fs::write(&transcript, " Reference. ").unwrap();
        let replace = |seconds, nanos, bytes: &[u8]| {
            fs::write(&audio, bytes).unwrap();
            let time = UNIX_EPOCH + Duration::new(seconds, nanos);
            fs::File::options().write(true).open(&audio).unwrap().set_modified(time).unwrap();
            assert_eq!(fs::metadata(&audio).unwrap().modified().unwrap(), time);
        };
        replace(SECOND, 100, b"abcd");
        let mut project = sp::from_lines("Mixed", "Hello.\nHello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        let engine = engine_tag(&p, &project, "higgs");
        let hash = blake3::hash(b"Reference.");
        let legacy = blake3::hash(format!(
            "speech-key-v1\x1fHello.\x1f\x1fAnna|4|{SECOND}|{hash}\x1f{engine}\x1f1.000|50|0.950|random|12.0\x1fauto\x1f"
        ).as_bytes()).to_hex()[..20].to_string();
        let previous = blake3::hash(format!(
            "speech-key-v2\x1fHello.\x1f\x1fAnna|4|{SECOND}.000000100|{hash}\x1f{engine}\x1f1|50|0.95|0|random|12\x1fauto\x1f"
        ).as_bytes()).to_hex()[..20].to_string();
        let signature = crate::voices::VoiceGeneration::read(&p.voices_dir, "Anna").unwrap().unwrap().signature();
        let current = blake3::hash(format!(
            "speech-key-v2\x1fHello.\x1f\x1f{signature}\x1f{engine}\x1f1|50|0.95|0|random|12\x1fauto\x1f"
        ).as_bytes()).to_hex()[..20].to_string();
        assert_ne!(current, previous);
        for (index, b) in project.chapters[0].blocks.iter_mut().enumerate() {
            let file = format!("{index}.flac");
            fs::write(dir.join(&file), b"test").unwrap();
            let take = Take {
                n: 1, file, text: b.text.clone(), spoken_text: Some(b.text.clone()), spoken_lang: Some("auto".into()),
                engine: engine.clone(), voice: "Anna".into(), seed: 777, temperature: 1.0, top_k: 50, top_p: 0.95,
                key: if index == 0 { legacy.clone() } else { previous.clone() },
                created: SECOND + 1, source: "synth".into(), native_speed: 1.0, ..Default::default()
            };
            b.takes = vec![take.clone(), Take { n: 2, created: SECOND, ..take }];
            b.active = Some(1);
        }
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let path = crate::speech::project_path(&p.workspace, &pid);
        let before = fs::read(&path).unwrap();
        let check = |book: &SpeechProject, states: [&str; 2]| {
            let all = keys(&p, book);
            assert_eq!(keys_checked(&p, book).unwrap(), all);
            assert_eq!(keys_cached(&p, book), all);
            assert_eq!(keys_cached(&p, book), all);
            assert_eq!(keys_cached_in(&p, book, &KeyLru::default()), all);
            let mut problems = Vec::new();
            for (b, state) in book.blocks().zip(states) {
                let key = &all[&b.id];
                assert_eq!(&block_key(&p, book, b).unwrap(), key);
                assert_eq!(sp::status_for(book, b, key), state);
                if state != "ready" {
                    problems.push(json!({ "block": b.id, "state": state }));
                }
            }
            assert_eq!(export_check(&p, &pid, book), problems);
            all
        };
        let first = &project.chapters[0].blocks[0];
        let initial = check(&project, ["ready", "ready"]);
        assert_eq!(initial[&first.id], legacy);
        assert_eq!(initial[&project.chapters[0].blocks[1].id], previous);
        assert_eq!(key_for_text(&p, &project, first, &first.text), current);
        let reopened = crate::speech::load(&p.workspace, &pid).unwrap();
        assert_eq!(check(&reopened, ["ready", "ready"]), initial);
        for change in 0..11 {
            let mut edited = project.clone();
            let b = &mut edited.chapters[0].blocks[0];
            match change {
                0 => b.active = Some(2),
                1 => b.takes[0].key.replace_range(..1, "x"),
                2 => b.takes[0].created = SECOND - 1,
                3 => b.takes[0].spoken_text = Some("Different.".into()),
                4 => b.takes[0].voice = "Other".into(),
                5 => b.takes[0].engine = "higgs:other".into(),
                6 => b.takes[0].text = "Different.".into(),
                7 => b.params = Some(tts_host::Params { max_tokens: 512, ..Default::default() }),
                8 => b.params = Some(tts_host::Params { temperature: 1.0001, ..Default::default() }),
                9 => b.params = Some(tts_host::Params { top_p: 0.9501, ..Default::default() }),
                _ => b.text = "Different.".into(),
            }
            assert_eq!(check(&edited, ["stale", "ready"])[&first.id],
                key_for_text(&p, &edited, &edited.chapters[0].blocks[0], &edited.chapters[0].blocks[0].text));
        }
        let mut approved = project.clone();
        let b = &mut approved.chapters[0].blocks[0];
        b.review = "approved".into();
        b.approved_take = Some(2);
        b.active = Some(2);
        check(&approved, ["ready", "ready"]);
        replace(SECOND, 200, b"efgh");
        check(&project, ["ready", "stale"]);
        replace(SECOND, 0, b"abcd");
        check(&project, ["ready", "stale"]);
        replace(SECOND + 2, 0, b"efgh");
        check(&project, ["stale", "stale"]);
        check(&approved, ["ready", "stale"]);
        approved.chapters[0].blocks[0].active = Some(1);
        check(&approved, ["stale", "stale"]);
        replace(SECOND, 100, b"abcd");
        fs::write(&transcript, "Other.").unwrap();
        check(&project, ["stale", "stale"]);
        fs::write(&transcript, "Reference.").unwrap();
        assert_eq!(check(&project, ["ready", "ready"]), initial);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read(&audio).unwrap(), b"abcd");
        fs::remove_file(&audio).unwrap();
        check(&project, ["stale", "stale"]);
    }

    #[test]
    fn legacy_references_presets_and_attempt_seeds_use_recorded_evidence() {
        use crate::engines::supertonic;

        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("Book", "Hello.", "Narrator");
        let engine = engine_tag(&p, &project, "higgs");
        let b = &mut project.chapters[0].blocks[0];
        b.own_ref = Some(sp::OwnRef { file: "own.wav".into(), text: "Sample.".into(), whole: true });
        let key = sp::indexed_key_v1(&project, &project.chapters[0].blocks[0], "base", &engine, 12.0, "", None);
        let b = &mut project.chapters[0].blocks[0];
        b.active = Some(2);
        b.takes.push(Take {
            n: 2, text: b.text.clone(), key, engine, voice: "ref:own.wav".into(), seed: 0,
            temperature: 1.0, top_k: 50, top_p: 0.95, ..Default::default()
        });
        let state = |book: &SpeechProject| {
            let b = &book.chapters[0].blocks[0];
            let key = block_key(&p, book, b).unwrap();
            assert_eq!(keys_cached(&p, book)[&b.id], key);
            sp::status_for(book, b, &key)
        };
        assert_eq!(state(&project), "ready");
        project.chapters[0].blocks[0].own_ref.as_mut().unwrap().whole = false;
        assert_eq!(state(&project), "stale");
        project.chapters[0].blocks[0].own_ref.as_mut().unwrap().whole = true;
        for (mode, seed) in [("inc", tts_host::SEED_RANGE - 1), ("dec", 1)] {
            project.settings.params.seed_mode = mode.into();
            project.settings.params.seed = seed;
            assert_eq!(state(&project), "ready");
            project.settings.params.seed = 17;
            assert_eq!(state(&project), "stale");
        }
        project.settings.params.seed_mode = "random".into();
        assert_eq!(state(&project), "ready");
        project.settings.engine = supertonic::ENGINE.into();
        project.settings.voice = Some("F1".into());
        project.chapters[0].blocks[0].own_ref = None;
        let engine = engine_tag(&p, &project, supertonic::ENGINE);
        let key = sp::indexed_key_v1(&project, &project.chapters[0].blocks[0], "preset:F1", &engine, 12.0, "", None);
        let take = &mut project.chapters[0].blocks[0].takes[0];
        take.voice = "F1".into();
        take.engine = engine;
        take.key = key;
        take.native_speed = 1.0;
        assert_eq!(state(&project), "ready");
        project.settings.params.steps += 1;
        assert_eq!(state(&project), "stale");
        project.settings.params.steps = supertonic::DEFAULT_STEPS;
        project.settings.params.speed += 0.0001;
        assert_eq!(state(&project), "stale");
    }

    #[test]
    fn selected_continuations_use_the_full_book_and_only_changed_inputs_need_preparation() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let lru = KeyLru::default();
        let mut project = sp::from_marked_text("t", "# One\nPrior.\n\nSource.\n# Two\ncot\n\nTail.", "Narrator");
        project.settings.auto_stress = false;
        project.settings.continuation = true;
        project.dictionary.push(Entry { kind: "regex".into(), ..rule("cot", "^cot$", "cat") });
        for b in &mut project.chapters[0].blocks {
            b.takes = ["one.wav", "one.wav", "two.wav"].into_iter().enumerate().map(|(i, file)| {
                Take { n: i as u32 + 1, file: file.into(), ..Default::default() }
            }).collect();
            b.active = Some(1);
        }
        let target = &project.chapters[1].blocks[0];
        let id = target.id.clone();
        let verify = |project: &SpeechProject, changed| {
            let all = checked_plain(&p, project, &project.dictionary);
            assert_eq!(counted(changed, || keys_cached_in(&p, project, &lru)), all);
            assert_eq!(counted(0, || keys_cached_in(&p, project, &lru)), all);
            all[&id].clone()
        };
        let first = verify(&project, 4);
        let ids = std::collections::HashSet::from([id.as_str()]);
        let selected = counted(1, || selected_keys(&p, &project, &ids).unwrap());
        assert_eq!(selected, BTreeMap::from([(id.clone(), first.clone())]));
        assert_eq!(counted(1, || block_key(&p, &project, target).unwrap()), first);
        let corrected = counted(1, || key_for_text(&p, &project, target, " cot"));
        assert_eq!(target.text, "cot");
        assert_eq!(corrected, reference(&p, &project, &Block { text: " cot".into(), ..target.clone() }, ""));
        assert_ne!(corrected, first);
        project.chapters[1].blocks[0].text = " cot".into();
        assert_eq!(verify(&project, 1), corrected);

        project.chapters[0].blocks[1].active = Some(2);
        assert_eq!(verify(&project, 0), corrected, "same source and file");
        project.chapters[0].blocks[1].hidden = true;
        assert_ne!(verify(&project, 1), corrected, "different source, same file");
        project.chapters[0].blocks[1].hidden = false;
        assert_eq!(verify(&project, 1), corrected);
        project.chapters[0].blocks[1].active = Some(3);
        assert_ne!(verify(&project, 1), corrected, "same source, different file");
        project.chapters[1].blocks[0].own_ref = Some(sp::OwnRef { file: "own.wav".into(), ..Default::default() });
        let own = verify(&project, 1);
        project.chapters[0].blocks[1].active = None;
        assert_eq!(verify(&project, 0), own);
        project.chapters[1].blocks[0].own_ref = None;
        assert_ne!(verify(&project, 1), corrected, "no active take masks the earlier source");
        project.chapters[0].blocks[1].active = Some(1);
        assert_eq!(verify(&project, 1), corrected);
        project.chapters[1].blocks[0].voice = Some("Anna".into());
        assert_ne!(verify(&project, 2), corrected, "the tail also gains a source");
    }

    #[test]
    fn unrelated_dictionary_edit_keeps_the_legacy_projection() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let cache = KeyLru::default();
        let mut book = sp::from_text("Book", "Hello.", "N");
        book.settings.auto_stress = false;
        book.chapters[0].blocks[0].own_ref = Some(sp::OwnRef {
            file: "own.wav".into(), text: "Sample.".into(), whole: true,
        });
        let block = &book.chapters[0].blocks[0];
        let key = sp::indexed_key_v1(&book, block, "base", &engine_tag(&p, &book, "higgs"), 12.0, "", None);
        let block = &mut book.chapters[0].blocks[0];
        let id = block.id.clone();
        block.active = Some(1);
        block.takes.push(Take {
            n: 1, text: block.text.clone(), spoken_text: Some(block.text.clone()), key: key.clone(),
            engine: "higgs".into(), source: "own".into(), ..Default::default()
        });
        V1_PROJECTIONS.set(0);
        assert_eq!(keys_cached_in(&p, &book, &cache)[&id], key);
        assert_eq!(V1_PROJECTIONS.get(), 1);
        book.dictionary.push(rule("other", "Absent", "Else"));
        assert_eq!(counted(0, || keys_cached_in(&p, &book, &cache))[&id], key);
        assert_eq!(V1_PROJECTIONS.get(), 1);
        assert_eq!(keys_checked(&p, &book).unwrap()[&id], key);
    }

    #[test]
    fn legacy_qc_refreshes_projected_words_without_recomputing_the_raw_key() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_text("Book", "ZX", "N");
        project.settings.auto_stress = false;
        project.settings.lang = "en".into();
        let block = &mut project.chapters[0].blocks[0];
        block.text = r#"<say-as interpret-as="characters">ZX</say-as>"#.into();
        block.own_ref = Some(sp::OwnRef { file: "own.wav".into(), text: "Sample.".into(), whole: true });
        let id = block.id.clone();
        let engine = engine_tag(&p, &project, "higgs");
        let legacy = sp::indexed_key_v1(&project, &project.chapters[0].blocks[0], "base", &engine, 12.0, "", None);
        let block = project.block_mut(&id).unwrap();
        block.takes.push(Take {
            n: 1, text: block.text.clone(), key: legacy.clone(), engine: "higgs".into(), source: "own".into(),
            spoken_text: Some("Z X".into()), file: "own.wav".into(), ..Default::default()
        });
        block.active = Some(1);
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let cache = KeyLru::default();
        let query = |computations| {
            let (book, revision) = load_for_checks(&p, &pid).unwrap();
            let snapshot = counted(computations, || {
                CheckSnapshot::new(&p, &book, None, CheckScope::Review, &pid, &cache, revision).unwrap()
            });
            let entry = snapshot.get(&id).unwrap();
            assert_eq!(entry.key, keys_checked(&p, &book).unwrap()[&id]);
            assert_eq!(entry.judged(&[1]).len(), usize::from(entry.key == legacy));
            entry.key.clone()
        };
        assert_eq!(query(1), legacy);
        pron_dict::save_global(&p.repo_root, &[rule("letter", "Z", "Zebra")]).unwrap();
        assert_ne!(query(0), legacy);
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        assert_eq!(query(0), legacy);
    }

    #[test]
    fn drama_qc_rechecks_dictionary_rules_matching_only_expanded_ssml() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_lines("Drama", "ZX\nUnrelated.\nOther.", "N");
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        project.settings.auto_stress = false;
        project.settings.lang = "en".into();
        let block = &mut project.chapters[0].blocks[0];
        block.text = r#"<say-as interpret-as="characters">ZX</say-as>"#.into();
        let id = block.id.clone();
        let original = keys_checked(&p, &project).unwrap()[&id].clone();
        let block = project.block_mut(&id).unwrap();
        block.active = Some(1);
        block.takes.push(Take { n: 1, key: original.clone(), ..Default::default() });
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let cache = KeyLru::default();
        let window = KeyLru::default();
        let query = |computations| {
            let (book, revision) = load_for_checks(&p, &pid).unwrap();
            let direct = keys_checked(&p, &book).unwrap();
            assert_eq!(counted(computations, || keys_cached_in(&p, &book, &window)), direct);
            let snapshot = counted(computations, || {
                CheckSnapshot::new(&p, &book, None, CheckScope::Review, &pid, &cache, revision).unwrap()
            });
            for block in book.blocks() {
                assert_eq!(snapshot.get(&block.id).unwrap().key, direct[&block.id]);
            }
            let entry = snapshot.get(&id).unwrap();
            assert_eq!(entry.judged(&[1]).len(), usize::from(entry.key == original));
            entry.key.clone()
        };
        assert_eq!(query(3), original);
        pron_dict::save_global(&p.repo_root, &[rule("absent", "Absent", "Missing")]).unwrap();
        assert_eq!(query(0), original);
        pron_dict::save_global(&p.repo_root, &[rule("letter", "Z", "(London)")]).unwrap();
        assert_ne!(query(1), original);
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        assert_eq!(query(1), original);
    }

    #[test]
    fn drama_cache_tracks_free_segments_exposed_by_an_earlier_rule() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut project = sp::from_lines("Drama", "AZ\nOther.", "N");
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        project.settings.auto_stress = false;
        project.settings.lang = "en".into();
        project.dictionary.push(Entry { kind: "regex".into(), ..rule("prefix", "^A", "Voice ") });
        let id = project.chapters[0].blocks[0].id.clone();
        let original = keys_checked(&p, &project).unwrap()[&id].clone();
        let block = project.block_mut(&id).unwrap();
        block.active = Some(1);
        block.takes.push(Take { n: 1, key: original.clone(), ..Default::default() });
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let cache = KeyLru::default();
        let window = KeyLru::default();
        let check = |computations, current| {
            let (book, revision) = load_for_checks(&p, &pid).unwrap();
            let direct = keys_checked(&p, &book).unwrap();
            assert_eq!(direct[&id] == original, current);
            assert_eq!(counted(computations, || keys_cached_in(&p, &book, &window)), direct);
            DRAMA_DRAFTS.set(0);
            let snapshot = counted(computations, || {
                CheckSnapshot::new(&p, &book, None, CheckScope::Review, &pid, &cache, revision).unwrap()
            });
            assert_eq!(DRAMA_DRAFTS.get(), computations);
            let entry = snapshot.get(&id).unwrap();
            assert_eq!(entry.key, direct[&id]);
            assert_eq!(entry.judged(&[1]).len(), usize::from(current));
        };
        check(2, true);
        pron_dict::save_global(&p.repo_root, &[rule("suffix", "Z", "(London)")]).unwrap();
        check(1, false);
        check(0, false);
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        check(1, true);
    }

    #[test]
    fn repeated_drama_review_reuses_both_silent_and_spoken_chapter_drafts() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut book = sp::from_marked_text("Drama", "# One\nFirst.\n# Two\ncot\n\nOther.", "N");
        book.settings.engine = crate::engines::models::DRAMA_TTS.into();
        book.settings.auto_stress = false;
        let chapter: Vec<_> = book.chapters[1].blocks.iter().map(|b| b.id.clone()).collect();
        assert_eq!(chapter.len(), 2);
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let cache = KeyLru::default();
        let review = |ids: &[String], drafts| {
            DRAMA_DRAFTS.set(0);
            let answer = review_ready(&p, &pid, Some(ids), &|_| panic!("unexpected progress"), &cache,
                ReviewBatch::default()).unwrap();
            assert_eq!(answer, json!({"checked": 0, "failed": []}));
            assert_eq!(DRAMA_DRAFTS.get(), drafts);
        };
        pron_dict::save_global(&p.repo_root, &[rule("quiet", "cot", "(тихо)")]).unwrap();
        review(&chapter, 2);
        review(&chapter, 0);
        review(&chapter[..1], 0);
        let (project, revision) = load_for_checks(&p, &pid).unwrap();
        let ids = chapter.iter().map(String::as_str).collect();
        let rendered = || CheckSnapshot::new(&p, &project, Some(&ids), CheckScope::Rendered, &pid, &cache, revision).unwrap();
        assert_eq!(rendered().blocks.len(), 1);
        assert_eq!(DRAMA_DRAFTS.get(), 0);
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        review(&chapter, 1);
        assert_eq!(rendered().blocks.len(), 2);
        assert_eq!(DRAMA_DRAFTS.get(), 1);
    }

    #[test]
    fn qc_chapter_and_single_take_share_one_book_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        fs::create_dir_all(&p.workspace).unwrap();
        let mut project = SpeechProject::default();
        project.settings.auto_stress = false;
        project.settings.continuation = true;
        project.settings.qc.asr_check = false;
        project.settings.qc.takes = 1;
        for chapter in 0..10 {
            let blocks = (0..500).map(|row| {
                let id = (chapter * 500 + row).to_string();
                Block { text: format!("Line {id}."), id, ..Default::default() }
            }).collect();
            project.chapters.push(sp::Chapter { id: chapter.to_string(), blocks, ..Default::default() });
        }
        let source = project.block_mut("4499").unwrap();
        source.active = Some(1);
        source.takes = ["a.wav", "b.wav"].into_iter().enumerate().map(|(i, file)| {
            Take { n: i as u32 + 1, file: file.into(), ..Default::default() }
        }).collect();
        let initial = keys_checked(&p, &project).unwrap();
        for b in &mut project.chapters[9].blocks {
            b.active = Some(2);
            b.takes = [1, 2].map(|n| Take {
                n, text: b.text.clone(), file: format!("{}-{n}.wav", b.id), key: initial[&b.id].clone(), ..Default::default()
            }).into();
        }
        let direct = keys_checked(&p, &project).unwrap();
        for b in &mut project.chapters[9].blocks {
            for take in &mut b.takes {
                take.key = direct[&b.id].clone();
            }
        }
        let chapter: BTreeMap<_, _> = project.chapters[9].blocks.iter().map(|b| (b.id.clone(), vec![2])).collect();
        let one = BTreeMap::from([("4500".into(), vec![1])]);
        let inspect = |project: &SpeechProject, expected: &BTreeMap<String, String>, eligible| {
            let ids = chapter.keys().map(String::as_str).collect();
            QC_VISITS.set(0);
            QC_CONTINUATION_BUILDS.set(0);
            QC_NORM_VISITS.set(0);
            QC_TAKE_VISITS.set(0);
            let snapshot = counted(500, || CheckSnapshot::new(&p, project, Some(&ids), CheckScope::Review, "test", &KeyLru::default(), None).unwrap());
            counted(0, || {
                for _ in 0..2 {
                    let (plan, _) = check_plan(&snapshot, &chapter, false).unwrap();
                    assert_eq!(plan.len(), 499 + usize::from(eligible));
                    for item in plan {
                        assert_eq!(item.take.n, 2);
                        assert_eq!(item.take.key, expected[&item.block.id]);
                    }
                    let (single, _) = check_plan(&snapshot, &one, false).unwrap();
                    assert_eq!(single.len(), usize::from(eligible));
                    assert!(single.iter().all(|item| item.take.n == 1));
                }
            });
            assert_eq!(snapshot.get("4500").unwrap().key, expected["4500"]);
            assert_eq!((QC_CONTINUATION_BUILDS.get(), QC_NORM_VISITS.get()), (1, 0));
            assert_eq!((QC_VISITS.get(), QC_TAKE_VISITS.get()), (5000, 1002), "chapter and previous source");
        };
        inspect(&project, &direct, true);
        project.block_mut("4499").unwrap().active = Some(2);
        let changed = keys_checked(&p, &project).unwrap();
        assert_ne!(changed["4500"], direct["4500"]);
        inspect(&project, &changed, false);

        project.settings.qc.heuristics.clear();
        let last = project.block_mut("4999").unwrap();
        last.takes.extend((3..=128).map(|n| Take {
            n, file: format!("last-{n}.wav"), key: changed["4999"].clone(), duration: 1.0,
            text: "кот дом сад".into(), spoken_lang: Some("ru".into()), spoken_text: Some("кот дом сад".into()),
            ..Default::default()
        }));
        last.active = Some(128);
        let pid = sp::new_id();
        let dir = takes_dir(&p, &pid);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&p.models_root).unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"}"#).unwrap();
        let path = dir.join("last-128.wav");
        crate::audio::wavio::write_mono_f32(&path, &vec![0.3; SR as usize], SR).unwrap();
        let before = take_audio(&path).unwrap();
        crate::speech::save(&p.workspace, &pid, &project).unwrap();
        let ids: Vec<_> = chapter.keys().cloned().collect();
        let single = ["4999".into()];
        let cache = KeyLru::default();
        let request = |selected: &[String], computations, cold: bool, replacement: Option<f32>| {
            let revision = crate::app::project_revision_at(&p.workspace.join(&pid)).unwrap();
            let progress = |_: Value| {
                if let Some(sample) = replacement {
                    crate::audio::wavio::write_mono_f32(&path, &vec![sample; SR as usize], SR).unwrap();
                    fs::File::options().write(true).open(&path).unwrap().set_modified(before.modified.unwrap()).unwrap();
                    assert!(take_audio(&path).unwrap() == before);
                }
            };
            QC_VISITS.set(0);
            QC_CONTINUATION_BUILDS.set(0);
            QC_NORM_VISITS.set(0);
            QC_TAKE_VISITS.set(0);
            QC_TAKE_LOOKUPS.set(0);
            QC_LAYOUT_BLOCKS.set(0);
            QC_LAYOUT_TAKES.set(0);
            let result = counted(computations, || review_ready(&p, &pid, Some(selected), &progress, &cache, ReviewBatch {
                recognise: Some(|_| Ok(crate::app::recognition::Heard { text: "кот дом сад".into(), words: Vec::new() })),
                ..Default::default()
            }));
            if replacement.is_some() {
                let error = result.unwrap_err();
                assert!(error.contains("audio changed during check"), "{error}");
                assert_eq!(crate::app::project_revision_at(&p.workspace.join(&pid)).unwrap(), revision);
            } else {
                assert_eq!(result.unwrap()["checked"], 1);
                assert_eq!(crate::app::project_revision_at(&p.workspace.join(&pid)).unwrap(), revision + 1);
            }
            assert_eq!(QC_VISITS.get(), if cold { 5000 } else { 0 });
            // Each load builds or validates the layout once, including a successful publication.
            let loads = 1 + usize::from(replacement.is_none());
            assert_eq!(QC_LAYOUT_BLOCKS.get(), 5000 * loads);
            let bound_takes = selected.len() * 2 + 128;
            assert_eq!(QC_LAYOUT_TAKES.get(), bound_takes + 130 * usize::from(replacement.is_none()),
                "only the requested rows and predecessor; publication binds the final row and its predecessor");
            assert_eq!(QC_CONTINUATION_BUILDS.get(), usize::from(cold));
            assert_eq!(QC_NORM_VISITS.get(), if replacement.is_some() { 0 } else { 5000 });
            assert_eq!(QC_TAKE_LOOKUPS.get(), selected.len() + 1);
            assert_eq!(QC_TAKE_VISITS.get(), if cold { selected.len() * 2 + 128 } else { 0 });
        };
        request(&ids, 500, true, Some(0.1));
        request(&single, 0, false, Some(0.2));
        request(&ids, 1, false, None);
        // The save advances the revision, not the preparation inputs. Only publication computes a fresh key.
        request(&single, 1, true, None);

        // The two missing takes must not invalidate 4999's continuation from 4998.
        let ids = ["4996", "4997", "4999"].map(String::from);
        let mut book = crate::speech::load(&p.workspace, &pid).unwrap();
        let last = book.block_mut("4999").unwrap();
        last.takes.iter_mut().find(|take| take.n == 128).unwrap().qc = None;
        last.error = None;
        let mut removed = Vec::new();
        for id in ["4996", "4997", "4998"] {
            let take = &mut book.block_mut(id).unwrap().takes[1];
            take.duration = 1.0;
            take.spoken_lang = Some("ru".into());
            take.spoken_text = Some("кот дом сад".into());
            let target = dir.join(&take.file);
            fs::copy(&path, &target).unwrap();
            if id != "4998" {
                removed.push(target);
            }
        }
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let revision = crate::app::project_revision_at(&p.workspace.join(&pid)).unwrap();
        let bytes = fs::metadata(crate::speech::project_path(&p.workspace, &pid)).unwrap().len() as usize;
        let progress = |event: Value| {
            if event["pct"] == 0 {
                for path in &removed {
                    fs::remove_file(path).unwrap();
                }
            }
        };
        QC_DOCUMENT_BYTES.set(0);
        QC_DOCUMENT_PARSES.set(0);
        QC_TARGET_COMPARISONS.set(0);
        QC_NORM_VISITS.set(0);
        let error = review_ready(&p, &pid, Some(&ids), &progress, &cache, ReviewBatch {
            recognise: Some(|_| Ok(crate::app::recognition::Heard { text: "кот дом сад".into(), words: Vec::new() })),
            ..Default::default()
        }).unwrap_err();
        assert_eq!(error.lines().count(), 2);
        for id in &ids[..2] {
            assert!(error.contains(&format!("{id}/2:")), "{error}");
        }
        assert_eq!(QC_DOCUMENT_BYTES.get(), bytes * 4, "one portion read and three content checks");
        assert_eq!(QC_DOCUMENT_PARSES.get(), 1);
        assert_eq!(QC_TARGET_COMPARISONS.get(), 3);
        assert_eq!(QC_NORM_VISITS.get(), 5000);
        assert_eq!(crate::app::project_revision_at(&p.workspace.join(&pid)).unwrap(), revision + 1);
        let mut saved = crate::speech::load(&p.workspace, &pid).unwrap();
        for id in &ids[..2] {
            assert_eq!(saved.block_mut(id).unwrap(), book.block_mut(id).unwrap());
        }
        let take = saved.block_mut("4999").unwrap().takes.iter().find(|take| take.n == 128).unwrap();
        assert!(take.qc.as_ref().unwrap().text_checked);
    }

    #[test]
    fn twenty_legacy_takes_share_the_observation_across_portions_and_import_indexes_once() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let dir = takes_dir(&p, &pid);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&p.models_root).unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"}"#).unwrap();
        let mut book = SpeechProject::default();
        book.settings.auto_stress = false;
        book.settings.lang = "ru".into();
        book.settings.qc.heuristics.clear();
        book.dictionary.push(Entry { kind: "regex".into(), ..rule("cat", "^кот", "кит") });
        book.dictionary.extend((0..2048).map(|i| rule(&format!("word{i}"), &format!("absent{i}"), "other")));
        let blocks = (0..5000).map(|row| Block {
            id: row.to_string(), text: "кот дом сад".into(), ..Default::default()
        }).collect();
        book.chapters.push(sp::Chapter { id: "chapter".into(), blocks, ..Default::default() });
        let key = block_key(&p, &book, &book.chapters[0].blocks[4999]).unwrap();
        let last = book.block_mut("4999").unwrap();
        last.active = Some(20);
        for n in 1..=20 {
            let file = format!("last-{n}.wav");
            crate::audio::wavio::write_mono_f32(&dir.join(&file), &vec![0.3; SR as usize], SR).unwrap();
            last.takes.push(Take {
                n, file, key: key.clone(), text: last.text.clone(), spoken_lang: Some("ru".into()),
                duration: 1.0, ..Default::default()
            });
        }
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let (book, revision) = load_for_checks(&p, &pid).unwrap();
        let snapshot = CheckSnapshot::new(&p, &book, Some(&["4999"].into()), CheckScope::Takes,
            &pid, &KeyLru::default(), revision).unwrap();
        let made = BTreeMap::from([("4999".into(), (1..=20).collect())]);
        let (plan, _) = check_plan(&snapshot, &made, false).unwrap();
        assert!(portion_len(&plan) < plan.len());
        let bytes = fs::metadata(crate::speech::project_path(&p.workspace, &pid)).unwrap().len() as usize;
        QC_DOCUMENT_BYTES.set(0);
        QC_DOCUMENT_PARSES.set(0);
        QC_SIDECAR_ENTRIES.set(0);
        QC_LEGACY_PROJECTIONS.set(0);
        QC_TARGET_COMPARISONS.set(0);
        QC_NORM_VISITS.set(0);
        QC_DICT_VALIDATIONS.set(0);
        let listen = |_: &Path| Ok(crate::app::recognition::Heard { text: "кит дом сад".into(), words: Vec::new() });
        let (checked, _) = run_checks(&pid, &snapshot, &made, false, &|_| {}, None, None, Some(listen)).unwrap();
        assert_eq!(checked, 20);
        assert_eq!(QC_DOCUMENT_BYTES.get(), bytes * 22, "two portion boundaries plus twenty judgments");
        assert_eq!(QC_DOCUMENT_PARSES.get(), 1);
        assert_eq!(QC_SIDECAR_ENTRIES.get(), 0, "legacy checks borrow the planning dictionary");
        assert_eq!(QC_LEGACY_PROJECTIONS.get(), 1, "identical takes share one projection across portions");
        assert_eq!(QC_TARGET_COMPARISONS.get(), 1);
        assert_eq!(QC_NORM_VISITS.get(), 5000);
        assert_eq!(QC_DICT_VALIDATIONS.get(), 0, "the planning snapshot validated the project regex");

        let mut saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = saved.block_mut("4999").unwrap();
        assert!(block.takes.iter().all(|t| t.qc.as_ref().is_some_and(|qc| qc.text_checked)));
        for take in &mut block.takes {
            take.spoken_text = Some("кит дом сад".into());
            take.qc = None;
        }
        crate::speech::save(&p.workspace, &pid, &saved).unwrap();
        let (with_words, revision) = load_for_checks(&p, &pid).unwrap();
        let snapshot = CheckSnapshot::new(&p, &with_words, Some(&["4999"].into()), CheckScope::Takes,
            &pid, &KeyLru::default(), revision).unwrap();
        QC_SIDECAR_ENTRIES.set(0);
        QC_LEGACY_PROJECTIONS.set(0);
        let (checked, _) = run_checks(&pid, &snapshot, &made, false, &|_| {}, None, None, Some(listen)).unwrap();
        assert_eq!(checked, 20);
        assert_eq!(QC_SIDECAR_ENTRIES.get(), 0, "saved words do not reload the planning dictionary");
        assert_eq!(QC_LEGACY_PROJECTIONS.get(), 0);
        let mut saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = saved.block_mut("4999").unwrap();
        assert!(block.takes.iter().all(|t| t.qc.as_ref().is_some_and(|qc| qc.text_checked)));
        for take in &mut block.takes {
            take.spoken_text = None;
        }
        block.active = Some(20);
        let take = &mut block.takes[19];
        take.source = "own".into();
        take.qc = None;
        take.pending_recording = crate::setup::sha256_file(&dir.join(&take.file), &|| false).unwrap();
        crate::speech::save(&p.workspace, &pid, &saved).unwrap();
        let pending = crate::speech::load(&p.workspace, &pid).unwrap();
        let block = &pending.chapters[0].blocks[4999];
        QC_VISITS.set(0);
        check_recording(&p, &pid, block, &block.takes[19], Some(listen)).unwrap();
        assert_eq!(QC_VISITS.get(), 5000, "the cold import lookup uses the index it builds");
    }

    #[test]
    fn legacy_projection_uses_recorded_inputs_and_the_current_batch_only() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("Book", "cat", "N");
        project.dictionary.push(Entry { voice: "A".into(), lang: "en".into(), engine: "higgs".into(),
            ..rule("cat", "cat", "kitten") });
        let base = Take { text: "cat".into(), spoken_lang: Some("en".into()), engine: "higgs:q8_0".into(),
            voice: "A".into(), ..Default::default() };
        for replacement in ["kitten", "feline"] {
            project.dictionary[0].say = replacement.into();
            let batch = KeyBatch::without_sources(&p, &project).unwrap();
            let block = &project.chapters[0].blocks[0];
            QC_LEGACY_PROJECTIONS.set(0);
            assert_eq!(batch.legacy_words(block, &base).as_ref(), replacement);
            for take in [
                Take { engine: "higgs:q6_k".into(), ..base.clone() },
                Take { text: "dog".into(), ..base.clone() },
                Take { spoken_lang: Some("ru".into()), ..base.clone() },
                Take { engine: crate::engines::models::DRAMA_TTS.into(), ..base.clone() },
                Take { voice: "B".into(), ..base.clone() },
            ] {
                let direct = take_transcript(&p, &project, block, &take, &project.dictionary).unwrap();
                assert_eq!(batch.legacy_words(block, &take).as_ref(), direct.as_str());
            }
            assert_eq!(QC_LEGACY_PROJECTIONS.get(), 5);
        }
    }

    #[test]
    fn observation_tracks_sidecar_bytes_and_prefers_inline_rules() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let mut book = sp::from_text("Book", "cat", "N");
        book.dictionary.push(rule("cat", "cat", "one"));
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let path = p.workspace.join(&pid).join("dictionary.json");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let one = fs::read(&path).unwrap();
        let two = serde_json::to_vec(&[rule("cat", "cat", "two")]).unwrap();
        assert_eq!(one.len(), two.len());
        let mut slot = None;
        let mut observe = || CheckRevision::current(&mut slot, &p, &pid, true, None)
            .map(|seen| seen.project.dictionary.first().map(|entry| entry.say.clone()));
        QC_SIDECAR_ENTRIES.set(0);
        assert_eq!(observe().unwrap().as_deref(), Some("one"));
        fs::write(&path, &two).unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        assert_eq!(observe().unwrap().as_deref(), Some("two"));
        fs::write(&path, "{").unwrap();
        assert_eq!(observe().unwrap_err(), crate::speech::load(&p.workspace, &pid).unwrap_err());
        fs::write(&path, &two).unwrap();
        assert_eq!(observe().unwrap().as_deref(), Some("two"));
        assert_eq!(QC_SIDECAR_ENTRIES.get(), 2);
        fs::remove_file(&path).unwrap();
        assert_eq!(observe().unwrap(), None);
        fs::write(&path, &one).unwrap();
        assert_eq!(observe().unwrap().as_deref(), Some("one"));
        assert_eq!(QC_SIDECAR_ENTRIES.get(), 3);
        let planned = DictionaryEvidence::planned(&book).unwrap();
        assert_eq!(planned, blake3::hash(&one));
        let mut observed = None;
        let mut with_plan = || CheckRevision::current(&mut observed, &p, &pid, true, Some((&book, planned)))
            .map(|seen| match seen.dictionary {
                DictionaryEvidence::Planned(digest) => {
                    assert_eq!(digest, planned);
                    book.dictionary[0].say.clone()
                }
                _ => seen.project.dictionary[0].say.clone(),
            });
        assert_eq!(with_plan().unwrap(), "one");
        fs::write(&path, &two).unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        assert_eq!(with_plan().unwrap(), "two");
        fs::write(&path, "{").unwrap();
        assert_eq!(with_plan().unwrap_err(), crate::speech::load(&p.workspace, &pid).unwrap_err());
        fs::write(&path, &one).unwrap();
        assert_eq!(with_plan().unwrap(), "one");
        assert_eq!(QC_SIDECAR_ENTRIES.get(), 4, "only the replacement needed new entries");
        fs::write(crate::speech::project_path(&p.workspace, &pid), serde_json::to_vec(&book).unwrap()).unwrap();
        fs::write(&path, "{").unwrap();
        assert_eq!(observe().unwrap().as_deref(), Some("one"));
        assert_eq!(with_plan().unwrap(), "one");
        assert_eq!(QC_SIDECAR_ENTRIES.get(), 4);
    }

    #[test]
    fn selective_publication_keeps_the_expanded_window_and_fresh_layout() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let cache = KeyLru::default();
        let mut book = sp::from_lines("Growth", "First.\nSecond.", "N");
        let first = book.chapters[0].blocks[0].id.clone();
        let ids = [first.as_str()].into();
        assert_eq!(keys_cached_in(&p, &book, &cache), keys_checked(&p, &book).unwrap());
        CheckSnapshot::new(&p, &book, Some(&ids), CheckScope::Takes, "test", &cache, Some(1)).unwrap();
        book.chapters[0].blocks.push(Block { id: "added".into(), text: "Third.".into(), ..Default::default() });
        let expected = keys_checked(&p, &book).unwrap();
        let mut batch = KeyBatch::without_sources(&p, &book).unwrap();
        with_cached_preparation(&mut batch, &cache, true, |batch, known, stored, index| {
            assert_eq!(index.as_ref().unwrap().blocks.len(), 2);
            let layout = std::sync::Arc::new(CheckIndex::build(&book, "test", Some(2)).unwrap());
            let (block, _) = layout.bind(batch, 0, &mut BoundLayouts::new()).unwrap();
            *index = Some(layout);
            assert_eq!(counted(0, || batch.key(block, Some((known, stored)))), expected[&first]);
            assert_eq!(counted(1, || keys_cached_in(&p, &book, &cache)), expected);
        });
        assert_eq!(counted(0, || keys_cached_in(&p, &book, &cache)), expected);
        QC_CONTINUATION_BUILDS.set(0);
        let selected = CheckSnapshot::new(&p, &book, Some(&["added"].into()), CheckScope::Takes, "test", &cache, Some(2)).unwrap();
        assert_eq!(selected.get("added").unwrap().key, expected["added"]);
        assert_eq!(QC_CONTINUATION_BUILDS.get(), 0);

        // The older window finishes last, after selective QC has prepared a new chapter.
        let mut expanded = book.clone();
        expanded.chapters.push(sp::Chapter {
            id: "next".into(),
            blocks: vec![Block { id: "fourth".into(), text: "Fourth.".into(), ..Default::default() }],
            ..Default::default()
        });
        let expanded_keys = keys_checked(&p, &expanded).unwrap();
        let inspect = |count| {
            let ids = ["fourth"].into();
            let checked = counted(count, || CheckSnapshot::new(
                &p, &expanded, Some(&ids), CheckScope::Takes, "test", &cache, Some(3),
            ).unwrap());
            assert_eq!(checked.get("fourth").unwrap().key, expanded_keys["fourth"]);
        };
        let mut window = KeyBatch::new(&p, &book).unwrap();
        with_cached_preparation(&mut window, &cache, false, |batch, known, stored, _| {
            for block in book.blocks() {
                assert_eq!(batch.key(block, Some((known, stored))), expected[&block.id]);
            }
            inspect(1);
        });
        inspect(0);
        assert_eq!(counted(0, || keys_cached_in(&p, &expanded, &cache)), expanded_keys);
    }

    #[test]
    fn delayed_window_index_cannot_republish_an_older_dictionary() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let cache = KeyLru::default();
        let mut book = sp::from_lines("Book", "First.\ncat", "N");
        book.settings.continuation = true;
        book.settings.auto_stress = false;
        let id = book.chapters[0].blocks[1].id.as_str();
        pron_dict::save_global(&p.repo_root, &[rule("cat", "cat", "one")]).unwrap();
        let old = keys_checked(&p, &book).unwrap();
        let mut window = KeyBatch::without_sources(&p, &book).unwrap();
        pron_dict::save_global(&p.repo_root, &[rule("cat", "cat", "two")]).unwrap();
        let new = keys_checked(&p, &book).unwrap();
        assert_ne!(old[id], new[id]);
        let inspect = |expected| {
            let ids = [id].into();
            let snapshot = counted(expected, || CheckSnapshot::new(
                &p, &book, Some(&ids), CheckScope::Takes, "test", &cache, Some(1),
            ).unwrap());
            assert_eq!(snapshot.get(id).unwrap().key, new[id]);
        };
        inspect(1);
        window.index_sources();
        with_cached_preparation(&mut window, &cache, false, |batch, known, stored, _| {
            for block in book.blocks() {
                assert_eq!(batch.key(block, Some((known, stored))), old[&block.id]);
            }
        });
        inspect(0);
        assert_eq!(counted(0, || keys_cached_in(&p, &book, &cache)), new);
    }

    #[test]
    fn delayed_and_sparse_windows_cannot_displace_an_indexed_revision() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let pid = sp::new_id();
        let cache = KeyLru::default();
        let mut book = sp::from_lines("Book", "First.\ncat\nLast.", "N");
        book.settings.auto_stress = false;
        book.dictionary.push(rule("cat", "cat", "one"));
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let (older, previous) = load_for_checks(&p, &pid).unwrap();
        let old_keys = keys_checked(&p, &older).unwrap();
        book.dictionary[0].say = "two".into();
        book.chapters[0].blocks[0].text = "Edited.".into();
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let (current, revision) = load_for_checks(&p, &pid).unwrap();
        assert!(revision > previous);
        let expected = keys_checked(&p, &current).unwrap();
        for block in &current.chapters[0].blocks[..2] {
            assert_ne!(expected[&block.id], old_keys[&block.id]);
        }
        let review = |count| {
            let snapshot = counted(count, || CheckSnapshot::new(
                &p, &current, None, CheckScope::Review, &pid, &cache, revision,
            ).unwrap());
            for block in current.blocks() {
                assert_eq!(snapshot.get(&block.id).unwrap().key, expected[&block.id]);
            }
        };
        review(3);
        let mut sparse = current.clone();
        sparse.chapters[0].blocks.truncate(1);
        assert_eq!(counted(0, || keys_cached_in(&p, &sparse, &cache)), keys_checked(&p, &sparse).unwrap());
        review(0);
        // The window took its project snapshot before QC but starts computing keys after it.
        assert_eq!(keys_cached_in(&p, &older, &cache), old_keys);
        assert_eq!(counted(0, || keys_cached_in(&p, &current, &cache)), expected);
        assert_eq!(keys_cached_in(&p, &older, &cache), old_keys);
        let delayed = CheckSnapshot::new(&p, &older, None, CheckScope::Review, &pid, &cache, previous).unwrap();
        for block in older.blocks() {
            assert_eq!(delayed.get(&block.id).unwrap().key, old_keys[&block.id]);
        }
        review(0);
        assert_eq!(cache.lock().unwrap()[0].1.index.as_ref().unwrap().revision, revision);
    }

    #[test]
    fn admission_order_preserves_same_id_edits_moves_and_removals() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let old = sp::from_lines("Book", "First.\nSecond.\nThird.", "N");
        let mut edited = old.clone();
        let rows = &mut edited.chapters[0].blocks;
        let removed = rows.remove(1).id;
        rows.swap(0, 1);
        rows[1].text = "Changed.".into();
        let id = rows[1].id.clone();
        let before = keys_checked(&p, &old).unwrap();
        let after = keys_checked(&p, &edited).unwrap();
        assert_ne!(before[&id], after[&id]);
        for warm in [false, true] {
            for selective_first in [false, true] {
                let cache = KeyLru::default();
                if warm {
                    let mut prior = old.clone();
                    prior.chapters[0].blocks[0].text = "Earlier.".into();
                    assert_eq!(keys_cached_in(&p, &prior, &cache), keys_checked(&p, &prior).unwrap());
                }
                let inspect = |count| {
                    let ids = [id.as_str()].into();
                    let selected = counted(count, || CheckSnapshot::new(
                        &p, &edited, Some(&ids), CheckScope::Takes, "test", &cache, Some(2),
                    ).unwrap());
                    assert_eq!(selected.get(&id).unwrap().key, after[&id]);
                };
                let mut reader = KeyBatch::new(&p, &old).unwrap();
                with_cached_preparation(&mut reader, &cache, selective_first, |batch, known, stored, index| {
                    if selective_first {
                        *index = Some(std::sync::Arc::new(CheckIndex::build(&old, "test", Some(1)).unwrap()));
                    }
                    for block in old.blocks() {
                        assert_eq!(batch.key(block, Some((known, stored))), before[&block.id]);
                    }
                    if selective_first {
                        assert_eq!(keys_cached_in(&p, &edited, &cache), after);
                    } else {
                        inspect(1);
                    }
                });
                assert!(!cache.lock().unwrap()[0].1.blocks.contains_key(&removed));
                inspect(0);
                assert_eq!(counted(0, || keys_cached_in(&p, &edited, &cache)), after);
            }
        }
    }

    #[test]
    fn single_take_after_dictionary_edits_preserves_the_other_4999_preparations() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let cache = KeyLru::default();
        let pid = sp::new_id();
        let mut book = SpeechProject::default();
        book.settings.auto_stress = false;
        for chapter in 0..10 {
            let blocks = (0..500).map(|row| {
                let id = (chapter * 500 + row).to_string();
                Block { text: format!("Line {id}."), id, ..Default::default() }
            }).collect();
            book.chapters.push(sp::Chapter { id: chapter.to_string(), blocks, ..Default::default() });
        }
        book.block_mut("11").unwrap().text = "cot".into();
        book.block_mut("4001").unwrap().text = "dog".into();
        let drama = book.block_mut("3000").unwrap();
        drama.engine = Some(crate::engines::models::DRAMA_TTS.into());
        drama.lang = "en".into();
        drama.text = r#"<say-as interpret-as="characters">ZX</say-as>"#.into();
        book.settings.qc.heuristics.clear();
        let dir = takes_dir(&p, &pid);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&p.models_root).unwrap();
        fs::write(p.models_root.join("active.json"), r#"{"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"}"#).unwrap();
        crate::audio::wavio::write_mono_f32(&dir.join("last.wav"), &vec![0.3; SR as usize], SR).unwrap();
        let last = book.block_mut("4999").unwrap();
        last.text = "кот дом сад".into();
        let key = block_key(&p, &book, &book.chapters[9].blocks[499]).unwrap();
        let last = book.block_mut("4999").unwrap();
        last.active = Some(1);
        last.takes.push(Take {
            n: 1, key, file: "last.wav".into(), text: last.text.clone(), duration: 1.0,
            spoken_text: Some(last.text.clone()), spoken_lang: Some("ru".into()), ..Default::default()
        });
        crate::speech::save(&p.workspace, &pid, &book).unwrap();
        let window = |computations| {
            let direct = keys_checked(&p, &book).unwrap();
            assert_eq!(counted(computations, || keys_cached_in(&p, &book, &cache)), direct);
            direct
        };
        let review = |id: &str, computations, checked| {
            let result = counted(computations, || review_ready(&p, &pid, Some(&[id.into()]), &|_| {}, &cache, ReviewBatch {
                recognise: Some(|_| Ok(crate::app::recognition::Heard { text: "кот дом сад".into(), words: Vec::new() })),
                ..Default::default()
            }).unwrap());
            assert_eq!(result["checked"], checked);
        };
        // Interleave a cold one-block lookup with a window that publishes the whole book first.
        let mut batch = KeyBatch::without_sources(&p, &book).unwrap();
        let initial = with_cached_preparation(&mut batch, &cache, true, |batch, known, stored, index| {
            assert!(known.is_empty());
            let layout = std::sync::Arc::new(CheckIndex::build(&book, &pid, None).unwrap());
            let (block, _) = layout.bind(batch, layout.by_id["4999"], &mut BoundLayouts::new()).unwrap();
            *index = Some(layout);
            let key = batch.key(block, Some((known, stored)));
            let refreshed = window(5000);
            assert_eq!(key, refreshed["4999"]);
            refreshed
        });
        assert_eq!(window(0), initial);
        drop(batch);
        // Both completion orders must hit the prewarmed entries while the other reader is active.
        let target = &book.chapters[9].blocks[499];
        let mut selective = KeyBatch::without_sources(&p, &book).unwrap();
        with_cached_preparation(&mut selective, &cache, true, |batch, known, stored, _| {
            assert_eq!(counted(0, || batch.key(target, Some((known, stored)))), initial["4999"]);
            assert_eq!(window(0), initial);
        });
        assert_eq!(window(0), initial);
        let mut refresh = KeyBatch::new(&p, &book).unwrap();
        with_cached_preparation(&mut refresh, &cache, false, |batch, known, stored, _| {
            let ids = ["4999"].into();
            let selected = counted(0, || CheckSnapshot::new(
                &p, &book, Some(&ids), CheckScope::Takes, &pid, &cache, None,
            ).unwrap());
            assert_eq!(selected.get("4999").unwrap().key, initial["4999"]);
            counted(0, || {
                for block in book.blocks() {
                    assert_eq!(batch.key(block, Some((known, stored))), initial[&block.id]);
                }
            });
        });
        assert_eq!(window(0), initial);
        pron_dict::save_global(&p.repo_root, &[rule("other", "Absent", "Else")]).unwrap();
        review("4999", 1, 1); // Only the fresh publication key.
        assert_eq!(window(0), initial);
        pron_dict::save_global(&p.repo_root, &[rule("cot", "cot", "cat")]).unwrap();
        review("11", 1, 0);
        pron_dict::save_global(&p.repo_root, &[rule("dog", "dog", "hound")]).unwrap();
        review("4999", 1, 1);
        let changed = window(2);
        assert_eq!(changed["11"], initial["11"]);
        assert_ne!(changed["4001"], initial["4001"]);
        assert_eq!(window(0), changed);

        let mut generations = Vec::new();
        for row in 20..30 {
            let unrelated = rule("other", "Absent", &format!("{pid}-{row}"));
            pron_dict::save_global(&p.repo_root, &[rule("dog", "dog", "hound"), unrelated]).unwrap();
            let id = row.to_string();
            let ids = std::collections::HashSet::from([id.as_str()]);
            let (project, revision) = load_for_checks(&p, &pid).unwrap();
            let snapshot = counted(0, || CheckSnapshot::new(
                &p, &project, Some(&ids), CheckScope::Review, &pid, &cache, revision,
            ).unwrap());
            assert_eq!(snapshot.get(&id).unwrap().key, initial[&id]);
            generations.push(std::sync::Arc::downgrade(&snapshot.batch.compiled));
        }
        // Only the dictionary LRU may own these compilations; each row saw a distinct generation.
        assert!(generations.iter().filter(|dict| dict.strong_count() > 0).count() <= 4);
        assert_eq!(window(0), changed);
        pron_dict::save_global(&p.repo_root, &[rule("letter", "Z", "(London)")]).unwrap();
        review("3000", 1, 0);
        let expanded = window(1); // The dog rule was removed from an unvisited row.
        assert_ne!(expanded["3000"], initial["3000"]);
        assert_eq!(expanded["4001"], initial["4001"]);
        pron_dict::save_global(&p.repo_root, &[]).unwrap();
        review("20", 0, 0);
        assert_eq!(window(1), initial);
    }

    #[test]
    fn legacy_judgments_share_global_validation_until_either_input_changes() {
        let _language = crate::i18n::test_language("ru");
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("Book", "cat", "N");
        project.dictionary.push(rule("cat", "cat", "kitten"));
        let global = Entry { kind: "regex".into(), ..rule("cat", "^cat$", "one") };
        pron_dict::save_global(&p.repo_root, std::slice::from_ref(&global)).unwrap();
        let batch = KeyBatch::without_sources(&p, &project).unwrap();
        let mut validation = LegacyValidation::new();
        let evidence = |book: &SpeechProject| {
            DictionaryEvidence::Sidecar(Some(blake3::hash(&serde_json::to_vec(&book.dictionary).unwrap())))
        };
        QC_GLOBAL_LOOKUPS.set(0);
        QC_DICT_VALIDATIONS.set(0);
        for _ in 0..20 {
            validation.check(&batch, &project, evidence(&project)).unwrap();
        }
        assert_eq!((QC_GLOBAL_LOOKUPS.get(), QC_DICT_VALIDATIONS.get()), (1, 0));
        pron_dict::save_global(&p.repo_root, &[Entry { say: "two".into(), ..global }]).unwrap();
        validation.check(&batch, &project, evidence(&project)).unwrap();
        assert_eq!(QC_GLOBAL_LOOKUPS.get(), 2);
        let mut edited = project.clone();
        edited.dictionary[0].say = "cats".into();
        validation.check(&batch, &edited, evidence(&edited)).unwrap();
        assert_eq!(QC_GLOBAL_LOOKUPS.get(), 3);
        edited.dictionary[0].id.clear();
        assert_eq!(validation.check(&batch, &edited, evidence(&edited)).unwrap_err(), checked_dictionary(&p, &edited).unwrap_err());
    }

    #[test]
    fn dictionary_evidence_allows_atomic_replacement_and_detects_restoration() {
        let root = tempfile::tempdir().unwrap();
        let path = pron_dict::global_path(root.path());
        let original = rule("cat", "cat", "one");
        pron_dict::save_global(root.path(), std::slice::from_ref(&original)).unwrap();
        let read = DictionaryRead::open(&path).unwrap().unwrap();
        assert!(read.unchanged(&path).unwrap());
        pron_dict::save_global(root.path(), &[rule("cat", "cat", "two")]).unwrap();
        assert!(!read.unchanged(&path).unwrap());
        pron_dict::save_global(root.path(), &[original]).unwrap();
        assert_eq!(blake3::hash(&fs::read(&path).unwrap()), read.digest);
        assert!(!read.unchanged(&path).unwrap());
    }

    #[test]
    fn dictionary_bytes_match_the_shared_reader_including_errors_and_noncanonical_json() {
        let _language = crate::i18n::test_language("en");
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut book = sp::from_text("Book", "cat", "N");
        book.dictionary.push(rule("cat", "cat", "first"));
        let initial = KeyBatch::without_sources(&p, &book).unwrap();
        let path = pron_dict::global_path(&p.repo_root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for bytes in [
            r#"{  "entries" : [ { "id":"cat", "say":"second", "find":"cat" } ] }"#,
            r#"{"version":2,"entries":[],"extra":true}"#,
            r#"{"entries":[],"version":"x"}"#,
            r#"{"version":1}"#,
            r#"{"entries":[],"entries":[]}"#,
            r#"{"entries":[{"id":"cat","find":"(","kind":"regex"}]}"#,
            "{",
        ] {
            fs::write(&path, bytes).unwrap();
            let direct = checked_dictionary(&p, &book);
            let snapshot = KeyBatch::without_sources(&p, &book);
            let entries = snapshot.as_ref().map(|batch| {
                batch.compiled.slots.iter().map(|s| s.entry.clone()).collect::<Vec<_>>()
            }).map_err(Clone::clone);
            assert_eq!(entries, direct);
            let mut validation = LegacyValidation::new();
            let read = DictionaryRead::open(&path).unwrap().unwrap();
            assert_eq!(validation.check_global(&initial, &read), direct.map(|_| ()));
            assert_eq!(validation.global.as_ref().map(|(digest, _)| *digest), Some(blake3::hash(bytes.as_bytes())));
            if let Ok(batch) = snapshot {
                let shared = pron_dict::compiled_with_global(&p.repo_root, &book.dictionary).unwrap();
                assert_eq!(batch.compiled.content_key(), shared.content_key());
                QC_DICT_VALIDATIONS.set(0);
                let mut validation = LegacyValidation::new();
                validation.check_global(&batch, &read).unwrap();
                assert_eq!(validation.global.as_ref().map(|(digest, _)| *digest), Some(blake3::hash(bytes.as_bytes())));
                assert_eq!(QC_DICT_VALIDATIONS.get(), 0);
            }
        }
    }

    #[test]
    fn legacy_validation_cannot_relabel_a_transient_global_replacement() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let project = sp::from_text("Book", "cat", "N");
        pron_dict::save_global(&p.repo_root, &[rule("cat", "cat", "one")]).unwrap();
        let batch = KeyBatch::without_sources(&p, &project).unwrap();
        let path = pron_dict::global_path(&p.repo_root);
        let valid = DictionaryRead::open(&path).unwrap().unwrap();
        let invalid = b"{".to_vec();
        fs::write(&path, &invalid).unwrap();
        let invalid = DictionaryRead::open(&path).unwrap().unwrap();
        let cause = checked_dictionary(&p, &project).unwrap_err();
        for (observed, replacement, expected) in [
            (&valid, &invalid, Ok(())), (&invalid, &valid, Err(cause.clone())),
        ] {
            let mut validation = LegacyValidation::new();
            QC_GLOBAL_LOOKUPS.set(0);
            fs::write(&path, &observed.bytes).unwrap();
            let captured = DictionaryRead::open(&path).unwrap().unwrap();
            fs::write(&path, &replacement.bytes).unwrap();
            assert_eq!(validation.check_global(&batch, &captured), expected);
            fs::write(&path, &observed.bytes).unwrap();
            assert_eq!(validation.check_global(&batch, &DictionaryRead::open(&path).unwrap().unwrap()), expected);
            assert_eq!(QC_GLOBAL_LOOKUPS.get(), 1);
            assert_eq!(validation.check_global(&batch, &invalid), Err(cause.clone()));
            validation.check_global(&batch, &valid).unwrap();
        }
    }

    #[test]
    fn selective_layout_does_not_visit_unrelated_history_and_rebinds_an_unversioned_edit() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let cache = KeyLru::default();
        let mut project = sp::from_lines("History", "Earlier.\nSelected.", "N");
        project.settings.continuation = false;
        let earlier = &mut project.chapters[0].blocks[0];
        earlier.takes = (1..=1000).map(|n| Take { n, ..Default::default() }).collect();
        earlier.active = Some(1000);
        let target = &mut project.chapters[0].blocks[1];
        target.takes = [1, 2].map(|n| Take { n, file: format!("{n}.wav"), ..Default::default() }).into();
        target.active = Some(2);
        let id = target.id.clone();
        let read = |project: &SpeechProject, visits, indexed| {
            QC_LAYOUT_TAKES.set(0);
            QC_TAKE_VISITS.set(0);
            let snapshot = CheckSnapshot::new(&p, project, Some(&[id.as_str()].into()), CheckScope::Takes,
                "test", &cache, Some(1)).unwrap();
            let block = snapshot.get(&id).unwrap();
            assert_eq!(block.take(2).unwrap().file, "2.wav");
            assert_eq!(block.key, keys_checked(&p, project).unwrap()[&id]);
            assert_eq!(QC_LAYOUT_TAKES.get(), visits);
            assert_eq!(QC_TAKE_VISITS.get(), indexed);
        };
        read(&project, 2, 2);
        read(&project, 2, 0);
        project.chapters[0].blocks[1].takes.reverse();
        read(&project, 3, 2);
        read(&project, 2, 0);
        project.settings.continuation = true;
        read(&project, 1002, 1002);
        project.chapters[0].blocks[0].takes.pop();
        read(&project, 2 + 999, 999);
        project.chapters[0].blocks[0].takes.push(Take { n: 1000, file: "fresh.wav".into(), ..Default::default() });
        read(&project, 2 + 1000, 1000);
    }

    #[test]
    fn window_and_qc_share_all_four_book_slots_but_not_revision_bound_positions() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let cache = KeyLru::default();
        let books: Vec<_> = (0..5).map(|_| {
            let mut book = sp::from_lines("Same", "First.\nSecond.", "N");
            book.created = 123;
            let pid = sp::new_id();
            crate::speech::save(&p.workspace, &pid, &book).unwrap();
            (pid, book)
        }).collect();
        let window = |i: usize, computations| {
            let book = &books[i].1;
            let direct = keys_checked(&p, book).unwrap();
            assert_eq!(counted(computations, || keys_cached_in(&p, book, &cache)), direct);
        };
        let qc = |i: usize, computations, visits| {
            let pid = &books[i].0;
            let (book, revision) = load_for_checks(&p, pid).unwrap();
            let id = &book.chapters[0].blocks[1].id;
            let ids = [id.as_str()].into();
            QC_VISITS.set(0);
            let snapshot = counted(computations, || {
                CheckSnapshot::new(&p, &book, Some(&ids), CheckScope::Review, pid, &cache, revision).unwrap()
            });
            assert_eq!(snapshot.get(id).unwrap().key, keys_checked(&p, &book).unwrap()[id]);
            assert_eq!(QC_VISITS.get(), visits);
        };
        for i in 0..4 {
            window(i, 2);
            qc(i, 0, 2);
        }
        assert_eq!(cache.lock().unwrap().len(), 4);
        for i in 0..4 {
            window(i, 0);
            qc(i, 0, 0);
        }
        crate::speech::save(&p.workspace, &books[3].0, &books[3].1).unwrap();
        qc(3, 0, 2);
        qc(4, 1, 2);
        window(4, 1);
        qc(1, 0, 0);
        window(0, 2);
        assert_eq!(cache.lock().unwrap().len(), 4);
    }

    #[test]
    fn five_continuing_books_created_together_keep_four_distinct_cache_slots() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let lru = KeyLru::default();
        let books: Vec<_> = (0..5).map(|i| {
            let mut project = sp::from_lines("same", "First.\nSecond.", "Narrator");
            project.created = 123;
            project.settings.continuation = true;
            let b = &mut project.chapters[0].blocks[0];
            b.takes.push(Take { n: 1, file: format!("{i}.wav"), ..Default::default() });
            b.active = Some(1);
            project
        }).collect();
        for (i, changed) in [(0, 2), (1, 2), (2, 2), (3, 2), (1, 0), (4, 2), (1, 0), (0, 2), (0, 0)] {
            let project = &books[i];
            let expected: BTreeMap<_, _> = project.blocks().map(|b| (b.id.clone(), reference(&p, project, b, ""))).collect();
            assert_eq!(counted(changed, || keys_cached_in(&p, project, &lru)), expected);
        }
        assert_eq!(lru.lock().unwrap().len(), 4);
    }

    #[test]
    fn racing_reads_return_their_own_continuation_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let lru = KeyLru::default();
        let mut a = sp::from_lines("book", "First.\ncot", "Narrator");
        a.settings.continuation = true;
        a.settings.auto_stress = false;
        a.dictionary.push(Entry { kind: "regex".into(), ..rule("cot", "^cot$", "cat") });
        let source = &mut a.chapters[0].blocks[0];
        source.takes.push(Take { n: 1, file: "one.wav".into(), ..Default::default() });
        source.active = Some(1);
        let mut b = a.clone();
        b.chapters[0].blocks[0].takes[0].file = "two.wav".into();
        b.chapters[0].blocks[1].text = " cot".into();
        let before = checked_plain(&p, &a, &a.dictionary);
        let after = checked_plain(&p, &b, &b.dictionary);
        assert_ne!(before, after);
        let start = std::sync::Barrier::new(2);
        let read = |project, expected: &BTreeMap<_, _>| {
            start.wait();
            for _ in 0..16 {
                assert_eq!(&keys_cached_in(&p, project, &lru), expected);
            }
        };
        std::thread::scope(|scope| {
            scope.spawn(|| read(&a, &before));
            scope.spawn(|| read(&b, &after));
        });
        assert_eq!(keys_cached_in(&p, &b, &lru), after);
        assert_eq!(counted(0, || keys_cached_in(&p, &b, &lru)), after);
        let mut edited = a.clone();
        edited.settings.normalize = !b.settings.normalize;
        let expected = keys_checked(&p, &edited).unwrap();
        let mut batch = KeyBatch::new(&p, &b).unwrap();
        with_cached_preparation(&mut batch, &lru, true, |batch, known, stored, _| {
            let target = &b.chapters[0].blocks[1];
            assert_eq!(batch.key(target, Some((known, stored))), after[&target.id]);
            assert_eq!(keys_cached_in(&p, &edited, &lru), expected);
        });
        assert_eq!(counted(0, || keys_cached_in(&p, &edited, &lru)), expected);
    }

    #[test]
    fn first_changes_only_the_matching_paragraph_with_a_valid_dictionary() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "First paragraph.\n\nSecond paragraph.", "Narrator");
        project.settings.auto_stress = false;
        let before = checked_plain(&p, &project, &[]);
        project.dictionary.push(rule("first", "First", "First!"));
        let after = checked_plain(&p, &project, &project.dictionary);
        let blocks = &project.chapters[0].blocks;
        assert_ne!(before[&blocks[0].id], after[&blocks[0].id]);
        assert_eq!(before[&blocks[1].id], after[&blocks[1].id]);
        assert_eq!(checked_plain(&p, &project.clone(), &project.dictionary), after);
    }

    #[test]
    fn leading_space_in_a_correction_breaks_the_anchor_only_for_that_block() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "cot\n\nOther.", "Narrator");
        project.settings.auto_stress = false;
        project.dictionary.push(Entry { kind: "regex".into(), ..rule("cot", "^cot$", "cat") });
        let before = checked_plain(&p, &project, &project.dictionary);
        let corrected = key_for_text(&p, &project, &project.chapters[0].blocks[0], " cot");
        project.chapters[0].blocks[0].text = " cot".into();
        let after = checked_plain(&p, &project, &project.dictionary);
        let blocks = &project.chapters[0].blocks;
        assert_eq!(corrected, after[&blocks[0].id]);
        assert_eq!(corrected, reference(&p, &project, &blocks[0], ""));
        assert_ne!(before[&blocks[0].id], corrected);
        assert_eq!(before[&blocks[1].id], after[&blocks[1].id]);
    }

    #[test]
    fn one_snapshot_keeps_unicode_matches_and_project_priority_until_the_next_batch() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "α\u{345}\n\nα\u{345}\n\nOther.", "Narrator");
        project.settings.auto_stress = false;
        project.settings.continuation = true;
        let source = &mut project.chapters[0].blocks[0];
        source.takes.push(Take { n: 1, file: "one.wav".into(), ..Default::default() });
        source.active = Some(1);
        project.dictionary = vec![rule("same", "αι", "first"), rule("second", "αι", "second")];
        let mut global = rule("same", "αι", "one");
        let path = pron_dict::global_path(&p.repo_root);
        pron_dict::save_global(&p.repo_root, std::slice::from_ref(&global)).unwrap();
        let original_len = fs::metadata(&path).unwrap().len();
        let before = checked_plain(&p, &project, &dictionary(&p, &project));
        let blocks = &project.chapters[0].blocks;
        let mut batch = KeyBatch::new(&p, &project).unwrap();
        let opts = prep_opts(&p, &project, "auto", "higgs", None, &[], false);
        assert_eq!(prep::prepare_compiled(&blocks[0].text, &opts.rules(), &batch.compiled).prepared.text, "first");
        assert_eq!(batch.key(&blocks[0], None), before[&blocks[0].id]);
        global.say = "two".into();
        pron_dict::save_global(&p.repo_root, &[global]).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), original_len);
        assert_eq!(batch.key(&blocks[1], None), before[&blocks[1].id]);
        let changed = checked_plain(&p, &project, &dictionary(&p, &project));
        assert_ne!(changed[&blocks[1].id], before[&blocks[1].id]);
        assert_eq!(changed[&blocks[2].id], before[&blocks[2].id]);
        project.dictionary.swap(0, 1);
        let reordered = checked_plain(&p, &project, &dictionary(&p, &project));
        assert_ne!(reordered[&blocks[0].id], changed[&blocks[0].id]);
        assert_eq!(reordered[&blocks[2].id], changed[&blocks[2].id]);
        project.dictionary[0].say = "edited".into();
        let edited = checked_plain(&p, &project, &dictionary(&p, &project));
        assert_ne!(edited[&blocks[1].id], reordered[&blocks[1].id]);
        assert_eq!(edited[&blocks[2].id], reordered[&blocks[2].id]);
    }

    #[test]
    fn a_bad_dictionary_cannot_return_a_cached_or_ready_take_and_recovers_in_place() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "cat\n\nOther.", "Narrator");
        project.settings.auto_stress = false;
        pron_dict::save_global(&p.repo_root, &[rule("cat", "cat", "one")]).unwrap();
        let before = checked(&p, &project);
        for b in &mut project.chapters[0].blocks {
            b.takes.push(Take { n: 1, key: before[&b.id].clone(), ..Default::default() });
            b.takes.push(Take { n: 2, ..Default::default() });
            b.active = Some(1);
        }
        let path = pron_dict::global_path(&p.repo_root);
        fs::write(&path, "{").unwrap();
        let error = keys_checked(&p, &project).unwrap_err();
        assert!(error.contains(&path.display().to_string()));
        let b = &project.chapters[0].blocks[1];
        let id = b.id.clone();
        let ids = std::collections::HashSet::from([id.as_str()]);
        assert_eq!(counted(0, || block_key(&p, &project, b)).unwrap_err(), error);
        assert_eq!(counted(0, || selected_keys(&p, &project, &ids)).unwrap_err(), error);
        assert_eq!(selected_keys(&p, &project, &Default::default()).unwrap_err(), error);
        let failed = keys_cached(&p, &project);
        for b in &mut project.chapters[0].blocks {
            assert_eq!(sp::status(b, &failed[&b.id]), "stale");
            b.takes.push(Take { n: 3, key: failed[&b.id].clone(), ..Default::default() });
            b.active = Some(3);
        }
        let direct = keys(&p, &project);
        let cached = keys_cached(&p, &project);
        for b in project.blocks() {
            for marker in [&direct[&b.id], &cached[&b.id], &key_for_text(&p, &project, b, "corrected")] {
                assert!(!marker.is_empty() && !marker.bytes().all(|byte| byte.is_ascii_hexdigit()));
                assert!(b.takes.iter().all(|take| &take.key != marker));
                assert_eq!(sp::status_for(&project, b, marker), "stale");
            }
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "{");
        assert!(!p.workspace.exists());
        let repaired = rule("cat", "cat", "two");
        pron_dict::save_global(&p.repo_root, std::slice::from_ref(&repaired)).unwrap();
        let after = checked_plain(&p, &project, &[repaired]);
        let blocks = &project.chapters[0].blocks;
        assert_ne!(before[&blocks[0].id], after[&blocks[0].id]);
        assert_eq!(before[&blocks[1].id], after[&blocks[1].id]);
        project.dictionary.push(rule("", "cat", "invalid"));
        assert!(keys_checked(&p, &project).is_err());
        assert!(block_key(&p, &project, &blocks[1]).is_err());
        assert!(selected_keys(&p, &project, &ids).is_err());
        assert_ne!(keys_cached(&p, &project), after);
    }

    #[test]
    fn correction_and_cache_follow_the_stress_model_only_for_the_russian_continuation() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let lru = KeyLru::default();
        let mut project = sp::from_lines("t", "First.\nNext.", "Narrator");
        project.settings.continuation = true;
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        let source = &mut project.chapters[0].blocks[0];
        source.takes.push(Take { n: 1, file: "first.wav".into(), ..Default::default() });
        source.active = Some(1);
        let corrected = "Замок.";
        let mut edited = project.clone();
        edited.chapters[0].blocks[1].text = corrected.into();
        let target = &edited.chapters[0].blocks[1];
        let opts = prep_opts(&p, &edited, "auto", &edited.settings.engine, None, &[], true);
        for model in [None, Some("tiny2"), Some("big_poetry")] {
            if let Some(name) = model {
                let dir = p.models_root.join("ruaccent/nn/nn_omograph").join(name);
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("model.onnx"), b"").unwrap();
                fs::write(dir.join("tokenizer.json"), b"").unwrap();
            }
            let fingerprint = prep::fingerprint(corrected, &opts.rules(), model);
            let expected = reference(&p, &edited, target, &fingerprint);
            assert_eq!(key_for_text(&p, &project, &project.chapters[0].blocks[1], corrected), expected);
            let all = checked(&p, &edited);
            assert_eq!(all[&target.id], expected);
            assert_eq!(counted(if model.is_none() { 2 } else { 1 }, || keys_cached_in(&p, &edited, &lru)), all);
        }
    }

    #[test]
    fn projected_keys_survive_reopen_and_only_invalidate_changed_readings() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut book = sp::from_text("t", "В доме 42 окна.\n\nТекст.\n\nКот.", "N");
        book.settings.lang = "ru".into();
        book.settings.auto_stress = false;
        book.settings.normalize = true;
        book.chapters[0].blocks[2].text = r#"<sub alias="кот">слон</sub>"#.into();
        let names: Vec<_> = book.blocks().map(|b| b.id.clone()).collect();
        let lru = KeyLru::default();
        let keys = |book: &SpeechProject| {
            let direct = keys_checked(&p, book).unwrap();
            assert_eq!(direct, keys_cached_in(&p, book, &lru));
            direct
        };
        let initial = keys(&book);
        let first = &mut book.chapters[0].blocks[0];
        first.active = Some(1);
        first.takes.push(Take {
            n: 1, key: initial[&first.id].clone(), file: "saved.wav".into(),
            engine: "higgs".into(), text: first.text.clone(), ..Default::default()
        });
        book.settings.normalize_off.push("numbers".into());
        let disabled = keys(&book);
        assert_ne!(disabled[&names[0]], initial[&names[0]]);
        assert_eq!(disabled[&names[1]], initial[&names[1]]);
        assert_eq!(disabled[&names[2]], initial[&names[2]]);
        book.dictionary.push(Entry { kind: "regex".into(), ..rule("animal", "^кот$", "тигр") });
        let alias = keys(&book);
        book.dictionary[0].say = "лев".into();
        let replaced = keys(&book);
        assert_ne!(disabled[&names[2]], alias[&names[2]]);
        assert_ne!(alias[&names[2]], replaced[&names[2]]);
        assert_eq!(disabled[&names[1]], replaced[&names[1]]);
        assert_eq!(disabled[&names[0]], replaced[&names[0]]);
        crate::speech::save(&p.workspace, "project", &book).unwrap();
        let loaded = crate::speech::load(&p.workspace, "project").unwrap();
        assert_eq!(keys_cached_in(&p, &loaded, &KeyLru::default()), replaced);
        book.dictionary.clear();
        book.settings.normalize_off.clear();
        assert_eq!(keys(&book), initial);
    }

    #[test]
    fn higgs_yo_dictionary_changes_invalidate_russian_reading_but_not_plain_blocks() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "Ученый.\n\nЗамок.\n\nHello.", "Narrator");
        project.settings.engine = crate::engines::acpp::HIGGS.into();
        project.settings.auto_stress = true;
        project.chapters[0].blocks[2].lang = "en".into();
        let blocks = &project.chapters[0].blocks;
        let base = p.models_root.join("ruaccent");
        let tiny = base.join("nn/nn_omograph/tiny2");
        fs::create_dir_all(&tiny).unwrap();
        fs::write(tiny.join("model.onnx"), b"").unwrap();
        fs::write(tiny.join("tokenizer.json"), b"").unwrap();
        fs::create_dir_all(base.join("user")).unwrap();
        let overlay = base.join("user/yo_words.json.gz");
        let lru = KeyLru::default();
        let initial = keys_cached_in(&p, &project, &lru);
        fs::write(&overlay, b"first").unwrap();
        let edited = keys_cached_in(&p, &project, &lru);
        fs::write(&overlay, b"other").unwrap();
        let replaced = keys_cached_in(&p, &project, &lru);
        assert_ne!(initial[&blocks[0].id], edited[&blocks[0].id]);
        assert_ne!(edited[&blocks[0].id], replaced[&blocks[0].id]);
        for b in &blocks[1..] {
            assert_eq!(initial[&b.id], replaced[&b.id]);
        }
        fs::remove_file(overlay).unwrap();
        assert_eq!(keys_cached_in(&p, &project, &lru), initial);
    }

    #[test]
    fn only_a_russian_stress_reader_follows_complete_model_pairs() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "Замок.\n\nЗамок.\n\nЗамок.\n\nЗамок.", "Narrator");
        project.settings.engine = crate::engines::qwen_tts::ENGINE_STRESS.into();
        project.chapters[0].blocks[1].engine = Some(crate::engines::qwen_tts::ENGINE.into());
        project.chapters[0].blocks[2].lang = "en".into();
        project.chapters[0].blocks[3].engine = Some(crate::engines::models::DRAMA_TTS.into());
        let mut off = project.clone();
        off.settings.auto_stress = false;
        let disabled = checked(&p, &off);
        let missing = checked(&p, &project);
        let blocks = &project.chapters[0].blocks;
        assert_ne!(missing[&blocks[1].id], disabled[&blocks[1].id], "base auto-stress flag");
        assert_eq!(missing[&blocks[2].id], disabled[&blocks[2].id]);
        let models = p.models_root.join("ruaccent/nn/nn_omograph");
        let tiny = models.join("tiny2");
        let big = models.join("big_poetry");
        fs::create_dir_all(&tiny).unwrap();
        fs::write(tiny.join("model.onnx"), b"").unwrap();
        assert_eq!(checked(&p, &project), missing);
        let mut batch = KeyBatch::new(&p, &project).unwrap();
        assert_eq!(batch.key(&blocks[0], None), missing[&blocks[0].id]);
        fs::write(tiny.join("tokenizer.json"), b"").unwrap();
        assert_eq!(batch.key(&blocks[0], None), missing[&blocks[0].id]);
        let small = checked(&p, &project);
        fs::create_dir_all(&big).unwrap();
        fs::write(big.join("tokenizer.json"), b"").unwrap();
        assert_eq!(checked(&p, &project), small);
        fs::write(big.join("model.onnx"), b"").unwrap();
        let large = checked(&p, &project);
        assert_eq!(checked(&p, &off), disabled);
        assert_ne!(small[&blocks[0].id], missing[&blocks[0].id]);
        assert_ne!(large[&blocks[0].id], small[&blocks[0].id]);
        for b in &blocks[1..] {
            assert_eq!(small[&b.id], missing[&b.id]);
            assert_eq!(large[&b.id], missing[&b.id]);
        }
        fs::remove_file(big.join("tokenizer.json")).unwrap();
        assert_eq!(checked(&p, &project), small);
        fs::remove_file(tiny.join("model.onnx")).unwrap();
        assert_eq!(checked(&p, &project), missing);
    }

    #[test]
    fn drama_keeps_the_remark_revision_except_where_words_are_now_spoken() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let mut project = sp::from_text("t", "До и после.\n\nДо (тихо) и после.\n\nДо (громкий голос) и после.", "Narrator");
        project.settings.engine = crate::engines::models::DRAMA_TTS.into();
        project.settings.auto_stress = false;
        let all = checked(&p, &project);
        for (index, b) in project.blocks().enumerate() {
            let previous = reference(&p, &project, b, "|drama3-remark-v1");
            assert_ne!(all[&b.id], reference(&p, &project, b, ""));
            assert_eq!(all[&b.id] != previous, index == 2);
        }
    }

    #[test]
    fn drama_preserves_already_spoken_numbers_and_long_parentheticals() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        let engine = crate::engines::models::DRAMA_TTS;
        let mut project = sp::from_text("t", "Текст.", "Narrator");
        project.settings.engine = engine.into();
        project.settings.auto_stress = false;
        project.settings.lang = "ru".into();
        let sixty = "слово ".repeat(9) + "голоса";
        assert_eq!(sixty.chars().count(), 60);
        for (text, changed) in [
            ("В 2020 (2020) году.".to_string(), false),
            ("В 2020 （2020） году.".to_string(), false),
            ("В (2020) году (тихо) сказал.".to_string(), false),
            (format!("До ({sixty}а) и после."), false),
            (format!("До （{sixty}а） и после."), false),
            (format!("До ({sixty}) и после."), true),
            ("До （громкий голос） и после.".to_string(), true),
            ("В (2020) году (громкий голос) сказал.".to_string(), true),
            ("До (громкий голос 2020) и после.".to_string(), true),
        ] {
            project.chapters[0].blocks[0].text = text;
            for normalize in [false, true] {
                project.settings.normalize = normalize;
                let b = &project.chapters[0].blocks[0];
                let opts = prep_opts(&p, &project, "ru", engine, None, &[], false);
                let fingerprint = prep::fingerprint(&b.text, &opts.rules(), None);
                let previous = reference(&p, &project, b, &format!("{fingerprint}|drama3-remark-v1"));
                let current = checked(&p, &project);
                assert_eq!(current[&b.id] != previous, changed, "{} normalize={normalize}", b.text);
            }
        }
    }
}

/// Renames a library voice (`rename` moves its files) and the Speech projects that speak with it follow: they name
/// the new voice, and a take made with the old name stays the block's voiced take, the voice being the same sound.
pub fn rename_voice(p: &SpeechPaths, from: &str, to: &str, rename: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let mut higgs = None;
    let mut using = Vec::new();
    for entry in std::fs::read_dir(&p.workspace).into_iter().flatten().flatten() {
        let pid = entry.file_name().to_string_lossy().into_owned();
        if !crate::speech::project_path(&p.workspace, &pid).is_file() {
            continue;
        }
        let Ok(project) = crate::speech::load(&p.workspace, &pid) else { continue };
        if project.clone().rename_voice(from, to) {
            let before = keys_with_higgs(p, &project, &mut higgs).unwrap_or_else(|_| invalid_keys(&project));
            using.push((pid, before));
        }
    }
    rename()?;
    for (pid, before) in using {
        crate::speech::edit(&p.workspace, &pid, |project| {
            project.rename_voice(from, to);
            let after = keys_with_higgs(p, project, &mut higgs).unwrap_or_else(|_| invalid_keys(project));
            for b in project.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
                if let (Some(old), Some(new)) = (before.get(&b.id), after.get(&b.id)) {
                    b.takes.iter_mut().filter(|t| &t.key == old).for_each(|t| t.key = new.clone());
                }
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
impl SpeechPaths {
    pub(crate) fn assert_higgs_remap(&self, directory: &Path) {
        use std::fs;
        fs::create_dir_all(&self.voices_dir).unwrap();
        let original = self.voices_dir.join("Before.wav");
        fs::write(&original, b"reference").unwrap();
        let mut book = sp::from_lines("Book", "Hello.", "Narrator");
        book.settings.engine = "higgs".into();
        book.settings.voice = Some("Before".into());
        book.settings.auto_stress = false;
        let key = block_key(self, &book, &book.chapters[0].blocks[0]).unwrap();
        let engine = engine_tag(self, &book, "higgs");
        let block = &mut book.chapters[0].blocks[0];
        block.active = Some(1);
        block.takes.push(Take {
            n: 1, file: "one.wav".into(), text: block.text.clone(), key, engine,
            voice: "Before".into(), source: "synth".into(), ..Default::default()
        });
        let pid = sp::new_id();
        crate::speech::save(&self.workspace, &pid, &book).unwrap();
        let template = directory.join("chat_template.jinja");
        rename_voice(self, "Before", "After", || {
            fs::write(&template, "b").unwrap();
            fs::rename(original, self.voices_dir.join("After.wav")).map_err(|e| e.to_string())
        }).unwrap();
        let renamed = crate::speech::load(&self.workspace, &pid).unwrap();
        let block = renamed.blocks().next().unwrap();
        assert_eq!(renamed.voice_of(block).as_deref(), Some("After"));
        assert_ne!(block.takes[0].key, block_key(self, &renamed, block).unwrap());
        fs::write(template, "a").unwrap();
        assert_eq!(block.takes[0].key, block_key(self, &renamed, block).unwrap());
    }

    pub(crate) fn assert_voxcpm_key(&self, directory: &Path) {
        use std::fs;
        fs::create_dir_all(&self.voices_dir).unwrap();
        fs::write(self.voices_dir.join("Reader.wav"), b"reference").unwrap();
        let mut book = sp::from_lines("Book", "Hello.", "Narrator");
        book.settings.engine = VOXCPM.into();
        book.settings.voice = Some("Reader".into());
        book.settings.auto_stress = false;
        let block = book.blocks().next().unwrap();
        let key = || keys_cached(self, &book)[&block.id].clone();
        let missing = key();
        let weights = speech_engines::voxcpm::gguf(&self.models_root);
        fs::create_dir_all(weights.parent().unwrap()).unwrap();
        fs::write(&weights, b"GGUFa").unwrap();
        let initial = key();
        assert_ne!(initial, missing);
        assert_eq!(initial, attempt_key(self, &book, block).unwrap().0);
        fs::remove_file(directory.join("voice.GgUf")).unwrap();
        assert_eq!(key(), initial);
        fs::write(weights, b"GGUFb").unwrap();
        assert_ne!(key(), initial);
    }
}

/// Что за движок и модель озвучивают блок — часть ключа дубля.
pub(crate) fn engine_tag(p: &SpeechPaths, project: &SpeechProject, engine: &str) -> String {
    if crate::engines::is_cloud(engine) {
        match CloudVoice::resolve(p, project, engine) {
            Ok(provider) => provider.tag(project, engine),
            Err(error) => format!("!{engine}: {error}"),
        }
    } else if engine == crate::engines::models::DRAMA_TTS {
        crate::engines::models::DRAMA_TTS.to_string()
    } else if engine == crate::engines::supertonic::ENGINE {
        format!("{}:int8", crate::engines::supertonic::ENGINE)
    } else if engine == speech_engines::catalog::MAT3 {
        match crate::engines::acpp::mat3::Identity::capture(&p.models_root) {
            Ok(identity) => identity.tag,
            Err(error) => format!("!{engine}: {error}"),
        }
    } else if engine == crate::engines::audio8::ENGINE {
        format!("{}:q8_0", crate::engines::audio8::ENGINE)
    } else if engine == VOXCPM {
        match voxcpm_source(&p.models_root) {
            Ok(source) => vox_tag(&VoxRoute::Base(source)),
            Err(error) => format!("!{engine}: {error}"),
        }
    } else if crate::engines::qwen_tts::is_engine(&engine) {
        format!("{}:{}", engine, crate::engines::models::qwen_quant(&p.models_root))
    } else {
        format!("higgs:{}", higgs_quant(p))
    }
}

pub(super) fn checked_dictionary(p: &SpeechPaths, project: &SpeechProject) -> Result<Vec<crate::text::pron_dict::Entry>, String> {
    use crate::text::pron_dict;
    let snapshot = pron_dict::compiled_with_global(&p.repo_root, &project.dictionary)?;
    Ok(snapshot.slots.iter().map(|slot| slot.entry.clone()).collect())
}

/// Записи словаря для проекта сверху вниз: его собственные, затем глобальные.
pub fn dictionary(p: &SpeechPaths, project: &SpeechProject) -> Vec<crate::text::pron_dict::Entry> {
    let mut all = project.dictionary.clone();
    all.extend(crate::text::pron_dict::load_global(&p.repo_root));
    all
}

pub(crate) fn takes_dir(p: &SpeechPaths, pid: &str) -> PathBuf {
    p.workspace.join(pid).join("takes")
}

fn seed_for(block: &str, n: u32) -> u64 {
    let h = blake3::hash(format!("{block}|{n}|{}", sp::now()).as_bytes());
    u64::from_le_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

fn resample_to(samples: Vec<f32>, sr: i32) -> Vec<f32> {
    if sr as u32 == SR || sr <= 0 {
        return samples;
    }
    let ratio = SR as f64 / sr as f64;
    let n = (samples.len() as f64 * ratio) as usize;
    (0..n)
        .map(|i| {
            let x = i as f64 / ratio;
            let a = x.floor() as usize;
            let f = (x - a as f64) as f32;
            let s0 = samples.get(a).copied().unwrap_or(0.0);
            let s1 = samples.get(a + 1).copied().unwrap_or(s0);
            s0 + (s1 - s0) * f
        })
        .collect()
}

/// 10 ms fade-in and fade-out at a piece's edges (Dub's `timeline`): no click where pieces and silences join.
fn fade_edges(samples: &mut [f32], sr: u32) {
    let n = ((sr as usize) / 100).min(samples.len() / 2);
    let len = samples.len();
    for k in 0..n {
        let f = k as f32 / n as f32;
        samples[k] *= f;
        samples[len - 1 - k] *= f;
    }
}

/// A soft breath of 0.18–0.26 s (Dub's `generate_breath_sample`), at `level` RMS of the speech it comes before.
fn breath(sr: u32, seed: usize, level: f32) -> Vec<f32> {
    let n = ((0.18 + (seed % 5) as f64 * 0.02) * sr as f64) as usize;
    let mut state: u32 = (seed as u32).wrapping_add(12345);
    let (mut lp, mut hp) = (0.0f32, 0.0f32);
    (0..n)
        .map(|i| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = ((state >> 9) as f32 / 8388608.0) - 1.0;
            lp += 0.35 * (noise - lp);
            hp += 0.12 * (lp - hp);
            let at = i as f32 / n as f32;
            let env = if at < 0.35 { (at / 0.35).powf(1.5) } else { ((1.0 - at) / 0.65).powf(1.2) };
            (lp - hp) * env * 0.75 * level
        })
        .collect()
}
