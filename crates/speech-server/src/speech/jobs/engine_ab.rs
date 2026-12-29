use super::*;
use crate::{app, jobs::check_cancelled, speech::storage};
use crate::audio::media::acting_process::{temporary_flac, TemporaryFlac, FlacError};
use director_candidate::{binding, hash};
use std::{collections::VecDeque, fs, sync::Mutex};

#[cfg(test)]
mod tests;

struct Ballot {
    token: String,
    project: PathBuf,
    revision: u64,
    block: String,
    sides: Vec<sp::AbSide>,
    profiles: Vec<crate::engines::profiles::synthesis::Session>,
    proof: String,
    original_key: String,
}

static BALLOTS: Mutex<VecDeque<Ballot>> = Mutex::new(VecDeque::new());

pub(in crate::speech) fn decide(
    p: &SpeechPaths, pid: &str, token: &str, picked: Option<usize>, close: bool,
) -> Result<Value, String> {
    let stale = || format!("{}: comparison changed", app::PROJECT_CHANGED);
    let dir = p.workspace.join(pid);
    let ballot = {
        let mut pending = BALLOTS.lock().unwrap_or_else(|e| e.into_inner());
        let index = pending.iter().position(|b| b.project == dir && b.token == token).ok_or_else(stale)?;
        pending.remove(index).ok_or_else(stale)?
    };
    let verify = |book: &SpeechProject| {
        for profile in &ballot.profiles {
            profile.verify().map_err(|_| stale())?;
        }
        let numbers = [ballot.sides[0].take, ballot.sides[1].take];
        let b = book.blocks().find(|b| b.id == ballot.block).ok_or_else(stale)?;
        if app::project_revision_at(&dir)? != ballot.revision
            || binding(p, pid, book, &ballot.block, &numbers).map_err(|_| stale())? != ballot.proof
        { return Err(stale()); }
        for side in &ballot.sides {
            let take = b.takes.iter().find(|t| t.n == side.take).ok_or_else(stale)?;
            let mut view = None;
            let (probe, mut keys, _) = comparison_input(p, book, b, &ballot.original_key, side, &mut view)
                .map_err(|_| stale())?;
            if keys.key_with_active(&probe, None, None).0 != take.key { return Err(stale()); }
        }
        Ok(b.active)
    };
    if close {
        let active = verify(&crate::speech::load(&p.workspace, pid)?)?;
        return Ok(json!({"changed":false,"active":active}));
    }
    app::with_exact_project_revision(ballot.revision, || storage::try_edit(&p.workspace, pid, |book| {
        verify(book)?;
        let params = if let Some(index) = picked {
            let block = book.blocks().find(|b| b.id == ballot.block).ok_or_else(stale)?;
            comparison_params(book, block, ballot.sides.get(index).ok_or_else(stale)?)?
        } else { None };
        let b = book.block_mut(&ballot.block).ok_or_else(stale)?;
        if let Some(index) = picked {
            let side = ballot.sides.get(index).ok_or_else(stale)?;
            b.engine = Some(side.engine.clone());
            b.params = params;
            if side.voice.is_some() { b.voice.clone_from(&side.voice); }
            if side.voice.is_some() || side.engine != crate::engines::models::DRAMA_TTS {
                b.match_previous = None;
            }
            b.active = Some(side.take);
            if b.pinned.is_some() { b.pinned = b.active; }
        }
        b.ab.push(sp::AbVote { sides: ballot.sides.clone(), picked });
        Ok(json!({"changed":picked.is_some(),"active":b.active}))
    }))
}

struct Prepared {
    take: Take,
    staged: tempfile::NamedTempFile,
    digest: String,
    library: Option<(String, String, String)>,
    generation: Option<std::rc::Rc<crate::voices::VoiceGeneration>>,
    snapshot: Option<JobSnapshot>,
    post_key: String,
}

#[cfg(test)]
pub(super) fn compare_with(
    p: &SpeechPaths, pid: &str, id: &str, sides: &[sp::AbSide], progress: &dyn Fn(Value),
    transcribe: impl FnMut(&str, &str) -> Result<(), String>,
    mut synthesize: impl FnMut(&SpeechPaths, &str, &SpeechProject, &Block, u32, &[crate::text::pron_dict::Entry],
        Option<&str>, Option<&JobSnapshot>) -> Result<LocalRender, String>,
) -> Result<Value, String> {
    compare_bound(p, pid, id, sides, progress, transcribe,
        |p, pid, project, b, n, entries, words, snapshot, _| synthesize(p, pid, project, b, n, entries, words, snapshot))
}

pub(super) fn compare_bound(
    p: &SpeechPaths, pid: &str, id: &str, sides: &[sp::AbSide], progress: &dyn Fn(Value),
    mut transcribe: impl FnMut(&str, &str) -> Result<(), String>,
    mut synthesize: impl FnMut(&SpeechPaths, &str, &SpeechProject, &Block, u32, &[crate::text::pron_dict::Entry],
        Option<&str>, Option<&JobSnapshot>, Option<&crate::voices::VoiceGeneration>) -> Result<LocalRender, String>,
) -> Result<Value, String> {
    let _references = take_origin::ReferenceJob::default();
    if sides.len() != 2 {
        return Err(t!("speech-ab-two"));
    }
    let initial = crate::speech::load(&p.workspace, pid)?;
    let before = initial.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-no-block", id = id.to_owned()))?;

    let mut transcripts = Vec::new();
    let mut profiles = Vec::new();
    for side in sides {
        check_cancelled()?;
        let Some(engine) = crate::engines::get(&side.engine).filter(|_| !crate::engines::is_cloud(&side.engine)) else {
            return Err(t!("speech-ab-engine", engine = side.engine.clone()));
        };
        let mut probe = before.clone().for_render();
        probe.params = comparison_params(&initial, before, side)?;
        let profile = initial.params_of(&probe).model_profile;
        let profiled = profile.is_some();
        if let Some(selection) = profile {
            if !crate::engines::supports(&engine, initial.lang_of(before)) {
                return Err("unsupported_language".into());
            }
            profiles.push(crate::engines::profiles::synthesis::Session::capture(
                &p.repo_root, &p.models_root, &side.engine, &selection,
            )?);
        }
        probe.engine = Some(side.engine.clone());
        let voice = side.voice.clone().or_else(|| initial.voice_of(&probe));
        if side.voice.is_none() {
            if before.match_previous.is_some() && side.engine == crate::engines::models::DRAMA_TTS {
                let previous = alignment::match_previous(&initial, before)?;
                alignment::recording(p, pid, &previous)?;
                continue;
            }
            if engine.clone != "none" && before.own_ref.as_ref().is_some_and(|r| !r.file.is_empty()) {
                if profiled && before.own_ref.as_ref().is_some_and(|r| r.text.trim().is_empty()) {
                    return Err("reference_text_required".into());
                }
                continue;
            }
            if engine.continuation && sp::continuation_source(&initial, &probe)
                .is_some_and(|(_, t)| t.duration > 0.5 && t.duration <= reference_limit_for(p, &side.engine) + 0.5)
            {
                continue;
            }
        }
        let Some(voice) = voice else {
            if profiled { return Err("reference_required".into()); }
            match side.engine.as_str() {
                crate::engines::models::DRAMA_TTS => return Err(t!("drama-needs-voice")),
                crate::engines::qwen_tts::ENGINE_STRESS => return Err(t!("render-qwen-stress-needs-voice")),
                VOXCPM => return Err(t!("render-voxcpm-needs-voice")),
                _ => continue,
            }
        };
        if engine.presets.iter().any(|preset| preset.id == voice) { continue; }
        if engine.clone == "none" {
            return Err(t!("speech-voice-not-preset", voice = voice, engine = engine.name.to_string()));
        }
        if voice.trim().is_empty() || voice.contains(['/', '\\', ':', '\0'])
            || crate::voices::lookup_audio(&p.voices_dir, &voice)?.is_none()
        { return Err(t!("voice-missing", name = voice)); }
        if side.engine != VOXCPM && (profiled || !transcripts.contains(&voice))
            && crate::voices::read_transcript(&p.voices_dir, &voice).is_none_or(|text| text.trim().is_empty())
        {
            if profiled { return Err("reference_text_required".into()); }
            transcripts.push(voice);
        }
    }
    for voice in transcripts {
        check_cancelled()?;
        transcribe(&voice, initial.lang_of(before))?;
    }
    let original_key = block_key(p, &initial, before)?;
    let original = binding(p, pid, &initial, id, &[])?;
    let mut views = [None, None];
    let mut plans = Vec::new();
    for (side, view) in sides.iter().zip(&mut views) {
        let (block, mut batch, post_key) = comparison_input(p, &initial, before, &original_key, side, view)?;
        let (identity, snapshot) = batch.attempt_identity(&block);
        let snapshot = snapshot?;
        let library = batch.comparison_voice(&block)?;
        let generation = batch.render_generation(&block)?;
        plans.push((block, batch, post_key, identity.into_render(), snapshot, library, generation));
    }
    let pair = uuid::Uuid::new_v4().simple().to_string();
    let dir = takes_dir(p, pid);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut prepared = Vec::new();
    for (i, (block, batch, post_key, key, snapshot, library, generation)) in plans.into_iter().enumerate() {
        check_cancelled()?;
        progress(json!({ "type":"progress", "stage":"speech_ab", "msg":t!("speech-ab-side", n = (i + 1) as i64), "pct": (i * 50) as i64 }));
        check_cancelled()?;
        let project = batch.project;
        let attempt = last_attempt(before, i as u32 + 1)?;
        let entries: Vec<_> = batch.compiled.slots.iter().map(|slot| slot.entry.clone()).collect();
        let mut run = || {
            #[cfg(test)]
            if let Some(JobSnapshot::Host(selected)) = &snapshot {
                if let Some(render) = render_snapshot_tests::RENDER.take() {
                    let captured = library.as_ref().map(|(name, _, _)| crate::voices::RenderVoice::capture(&p.voices_dir, name)).transpose()?;
                    let (samples, ignored, take) = render(selected, attempt)?;
                    return Ok((samples, ignored, take, captured.map(|voice| voice.recording_revision().to_owned())));
                }
            }
            synthesize(p, pid, project, &block, attempt, &entries, None, snapshot.as_ref(), generation.as_deref())
        };
        let (samples, _, mut take, captured) = run()?;
        if captured.as_deref() != library.as_ref().map(|(_, _, revision)| revision.as_str()) {
            return Err(t!("speech-fragment-edited"));
        }
        take.key_recording = captured.and_then(|revision| sp::retake_recording(project, &block, revision));

        check_cancelled()?;
        if let Some(sp::TakeOrigin::Rendered { voice: sp::VoiceOrigin::Library { audio_revision, .. }, .. }) = &take.origin {
            if library.as_ref().is_none_or(|(_, _, revision)| revision != audio_revision) {
                return Err(t!("speech-fragment-edited"));
            }
        }
        take.key = key;
        take.source = "ab".into();
        take.file = format!("{pair}-{i}.flac");
        take.duration = samples.len() as f64 / SR as f64;
        let audio = check_side(p, pid, &initial, project, &block, &mut take, &samples, library.as_ref().map(|v| v.0.as_str()))?;
        let mut staged = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
        take.bytes = std::io::copy(&mut fs::File::open(audio.path()).map_err(|e| e.to_string())?, &mut staged)
            .map_err(|e| e.to_string())?;
        let digest = hash(staged.path())?;
        if digest != hash(audio.path())? { return Err(t!("speech-fragment-edited")); }
        audio.verify_encoded(|| check_cancelled().map_err(FlacError::Cancelled)).map_err(|e| e.to_string())?;
        prepared.push(Prepared { take, staged, digest, library, snapshot, post_key, generation });
    }
    check_cancelled()?;
    let mut published = Vec::new();
    let mut voice_locks = Vec::new();
    let commit = storage::try_edit(&p.workspace, pid, |fresh| {
        let revision = app::project_revision_at(&p.workspace.join(pid))?;
        let target = fresh.blocks().find(|b| b.id == id).ok_or_else(|| t!("speech-fragment-edited"))?;
        // Only appended inactive takes can be rebased onto this comparison.
        let mut baseline = fresh.clone();
        baseline.block_mut(id).expect("checked block").takes.truncate(before.takes.len());
        if binding(p, pid, &baseline, id, &[])? != original { return Err(t!("speech-fragment-edited")); }
        let mut voted = Vec::new();
        let mut details = Vec::new();
        let mut takes = Vec::new();
        for (i, (side, item)) in sides.iter().zip(prepared).enumerate() {
            check_cancelled()?;
            let mut view = None;
            let (probe, mut check, post) = comparison_input(p, fresh, before, &original_key, side, &mut view)?;
            let mut take = item.take;
            if let Some(selected) = &item.snapshot {
                selected.verify(check.project.engine_of(&probe), render_preset(check.project, &probe), &take.engine)?;
            }
            if post != item.post_key || check.key_with_active(&probe, None, None).0 != take.key
                || check.comparison_voice(&probe)? != item.library
            { return Err(t!("speech-fragment-edited")); }
            if let Some(voice) = item.generation {
                voice_locks.extend(voice.publication(&p.voices_dir)?);
            }
            take.n = last_attempt(target, i as u32 + 1)?;
            take.file = format!("{id}-{}.flac", take.n);
            if !sp::recording_file(&take.file) || fresh.blocks().flat_map(|b| &b.takes)
                .any(|t| t.file.eq_ignore_ascii_case(&take.file))
            {
                return Err(format!("invalid or occupied take file: {}", take.file));
            }
            take.comparison = Some(sp::Comparison::rendered(&pair, i, side, fresh, target, &take, item.library));
            voted.push(sp::AbSide { take: take.n, ..side.clone() });
            details.push(json!({"take":take.n,"engine":side.engine,"voice":take.voice,"lang":check.project.lang_of(&probe),
                "model_profile":check.project.params_of(&probe).model_profile,
                "reason_code":if check.project.params_of(&probe).model_profile.is_none() { Some("no_profile") } else { None },
                "params":check.project.params_of(&probe),"seed":take.seed,"temperature":take.temperature,
                "top_k":take.top_k,"top_p":take.top_p,"check":take.qc}));
            let path = dir.join(&take.file);
            item.staged.persist_noclobber(&path).map_err(|e| e.to_string())?;
            published.push(path.clone());
            if hash(&path)? != item.digest { return Err(t!("speech-fragment-edited")); }
            takes.push(take);
        }
        let numbers = [voted[0].take, voted[1].take];
        fresh.block_mut(id).expect("checked block").takes.extend(takes);
        let proof = binding(p, pid, fresh, id, &numbers)?;
        for profile in &profiles {
            profile.verify()?;
        }
        check_cancelled()?;
        let token = format!("engine-{}", uuid::Uuid::new_v4().simple());
        let result = json!({"takes":numbers,"comparison_token":token,"sides":details});
        Ok((result, Ballot { token, project:p.workspace.join(pid), revision:revision + 1,
            block:id.into(), sides:voted, profiles, proof, original_key }))
    });
    match commit {
        Ok((result, ballot)) => {
            let mut pending = BALLOTS.lock().unwrap_or_else(|e| e.into_inner());
            pending.push_front(ballot);
            pending.truncate(128);
            Ok(result)
        }
        Err(mut error) => {
            for path in published {
                if let Err(cause) = fs::remove_file(&path) {
                    error.push_str(&format!("; {}: {cause}", path.display()));
                }
            }
            Err(error)
        }
    }
}

fn check_side(
    p: &SpeechPaths, pid: &str, original: &SpeechProject, book: &SpeechProject, b: &Block, take: &mut Take, samples: &[f32],
    library: Option<&str>,
) -> Result<TemporaryFlac, String> {
    let audio = temporary_flac(samples, SR, &check_cancelled).map_err(|e| e.to_string())?;
    let qc = &book.settings.qc;
    if !qc.asr_check && !qc.similarity && qc.heuristics.is_empty() {
        take.qc = marked(None, &take.flawed);
        return Ok(audio);
    }
    let mut input = qc_shared::CheckInput::prepare(take, audio.decoded.clone(), true,
        |file| crate::audio::wavio::read_mono_f32(file).map(|(samples, _)| samples))?;
    let lang = recorded_language(book, b, take);
    let primary = if qc.asr_check {
        input.asr = CheckAsr::Enabled;
        let model = app::recognition::CheckModel::selected(&p.repo_root, &p.models_root)?;
        model.supports(&lang, true)?;
        tts_host::make_room(&p.models_root);
        let verify = || { check_cancelled()?; model.verify(&p.repo_root, &p.models_root, true) };
        let files = [(audio.path().to_owned(), lang.clone(), b.id.clone())];
        let heard = model.transcribe(&p.models_root, &files, &verify)?.pop().transpose()?.ok_or("missing recognition")?;
        verify()?;
        Some(heard)
    } else {
        input.asr = CheckAsr::Disabled;
        None
    };
    let norm = voice_norm(original, (!take.voice.is_empty()).then_some(take.voice.as_str()));
    let spoken = take.spoken_text.as_deref().unwrap_or(&take.text);
    let check = qc_shared::judge_input::<String>(
        &input, CheckSpec::for_take(book, b, take, spoken, &lang, norm), primary.as_ref(),
        |file| non_speech(p, file), |_| Err("missing primary recognition".into()),
        |file| app::recognition::second_opinion(&p.repo_root, &p.models_root, file, &lang),
        |file| {
            if !qc.similarity { return Ok(None); }
            check_cancelled()?;
            let engine = book.engine_of(b);
            let limit = reference_limit_for(p, engine);
            let reference;
            let path = if let Some(name) = library {
                crate::voices::audio_path(&p.voices_dir, name).ok_or_else(|| t!("voice-missing", name = name.to_owned()))?.to_path_buf()
            } else if b.match_previous.is_some() {
                recording_path(&takes_dir(p, pid), &alignment::match_previous(book, b)?.take.file)?
            } else if preset_of(engine, book.voice_of(b).as_deref()).is_some() {
                return Ok(None);
            } else if let Some(own) = b.own_ref.as_ref().filter(|r| !r.file.is_empty()) {
                reference = own_reference(&p.workspace.join(pid), own, limit)?;
                reference.path.clone()
            } else if let Some((_, previous)) = sp::continuation_source(book, b).filter(|(_, t)| {
                crate::engines::get(engine).is_some_and(|e| e.continuation)
                    && t.duration > 0.5 && t.duration <= limit + 0.5
            }) {
                recording_path(&takes_dir(p, pid), &previous.file)?
            } else {
                return Ok(None);
            };
            let mut emb = dub_faces::VoiceEmbedder::load(&dub_faces::wespeaker_path(&p.models_root)).map_err(|e| e.to_string())?;
            let vector = voice_embedding(&mut emb, &path)?;
            let actual = voice_embedding(&mut emb, file)?;
            Ok(Some(actual.iter().zip(vector).map(|(a,b)| *a as f64 * b as f64).sum()))
        },
    )?;
    audio.verify_decoded(|| check_cancelled().map_err(FlacError::Cancelled)).map_err(|e| e.to_string())?;
    take.qc = marked(Some(check), &take.flawed);
    Ok(audio)
}
