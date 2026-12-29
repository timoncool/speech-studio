use super::*;
use crate::{app, jobs::check_cancelled, speech::{review_montage::{Inputs, digest}, storage}};
use crate::audio::media::acting_process::{temporary_flac, FlacError, TemporaryFlac};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Candidate {
    pub snapshot: String,
    pub block_id: String,
    voice: Option<String>,
    rate: Option<f64>,
    match_previous: Option<bool>,
    #[serde(default)]
    check: bool,
}

pub(in crate::speech) fn hash(path: &Path) -> Result<String, String> {
    if !std::fs::symlink_metadata(path).map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular recording".into());
    }
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = blake3::Hasher::new();
    std::io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?;
    Ok(hash.finalize().to_hex().to_string())
}

pub(in crate::speech) fn binding(
    p: &SpeechPaths, pid: &str, book: &SpeechProject, id: &str, numbers: &[u32],
) -> Result<String, String> {
    let target = book.blocks().find(|b| b.id == id).ok_or("unknown block")?;
    let mut document = json!(book);
    document.as_object_mut().expect("project object").remove("suspended_language_blocks");
    let mut evidence = vec![document];
    let mut recording = |dir: PathBuf, file: &str| -> Result<(), String> {
        if !sp::recording_file(file) { return Err("invalid recording".into()); }
        evidence.push(json!([file,hash(&dir.join(file))?]));
        Ok(())
    };
    for number in numbers {
        let take = target.takes.iter().find(|t| t.n == *number && t.pending_recording.is_none())
            .ok_or("missing take")?;
        recording(takes_dir(p, pid), &take.file)?;
    }
    for b in book.blocks() {
        if let Some(t) = b.takes.iter().find(|t| Some(t.n) == b.active) {
            if !sp::recording_file(&t.file) { return Err("invalid recording".into()); }
            if takes_dir(p, pid).join(&t.file).try_exists().map_err(|e| e.to_string())? {
                recording(takes_dir(p, pid), &t.file)?;
            }
        }
        if let Some(r) = b.own_ref.as_ref().filter(|r| !r.file.is_empty()) {
            recording(p.workspace.join(pid).join("refs"), &r.file)?;
        }
    }
    let mut voices = std::collections::BTreeSet::new();
    for b in book.blocks() {
        if let Some(name) = book.voice_of(b) {
            if preset_of(book.engine_of(b), Some(&name)).is_none() { voices.insert(name); }
        }
    }
    for t in &target.takes {
        if numbers.contains(&t.n) && !t.voice.is_empty() && !t.voice.starts_with("ref:")
            && preset_of(t.engine.split(':').next().unwrap(), Some(&t.voice)).is_none()
        {
            voices.insert(t.voice.clone());
        }
    }
    for name in voices {
        let audio = crate::voices::lookup_audio(&p.voices_dir, &name)?;
        evidence.push(json!([name, audio.as_deref().map(hash).transpose()?, crate::voices::read_transcript(&p.voices_dir,&name)]));
    }
    Ok(digest(&json!(evidence)))
}

impl Candidate {
    fn view(&self, p: &SpeechPaths, mut book: SpeechProject) -> Result<SpeechProject, String> {
        let b = book.blocks().find(|b| b.id == self.block_id).ok_or("unknown block")?;
        let engine = book.engine_of(b).to_owned();
        let manifest = crate::engines::get(&engine).filter(|_| !crate::engines::is_cloud(&engine))
            .ok_or("local engine required")?;
        if b.hidden || sp::silent_for(&book, b) || b.active.is_none() {
            return Err("missing spoken block".into());
        }
        if let Some(enable) = self.match_previous {
            if self.rate.is_some() || self.voice.is_some() {
                return Err("match_previous is a separate action".into());
            }
            if !enable && b.match_previous.is_none() { return Err("not linked".into()); }
            let link = enable.then(|| alignment::propose(&book, b)).transpose()?;
            book.block_mut(&self.block_id).ok_or("unknown block")?.match_previous = link;
            return Ok(book);
        }
        let mut params = book.params_of(b).clone();
        if let Some(rate) = self.rate {
            if !manifest.params.iter().any(|s| s.key == "speed") { return Err("unsupported rate".into()); }
            params.speed = rate;
            params.checked()?;
        }
        let mut voice = book.voice_of(b);
        if let Some(name) = &self.voice {
            if name.trim().is_empty() || name.contains(['/', '\\', ':', '\0'])
                || (preset_of(&engine, Some(name)).is_none() && (manifest.clone == "none"
                    || crate::voices::lookup_audio(&p.voices_dir, name)?.is_none()))
            {
                return Err("invalid voice".into());
            }
            voice = Some(name.clone());
            book.settings.continuation = false;
        }
        if book.settings.one_voice {
            book.settings.engine.clone_from(&engine);
            book.settings.voice = voice.clone();
            book.settings.params = params.clone();
        }
        let b = book.block_mut(&self.block_id).ok_or("unknown block")?;
        b.ab.clear();
        b.engine = Some(engine);
        b.voice = voice;
        b.params = Some(params);
        if self.voice.is_some() { b.own_ref = None; }
        Ok(book)
    }

    pub(in crate::speech) fn prepare(&self, p: &SpeechPaths, pid: &str, book: SpeechProject) -> Result<String, String> {
        let b = book.blocks().find(|b| b.id == self.block_id).ok_or("unknown block")?;
        let original = binding(p, pid, &book, &self.block_id, &[b.active.ok_or("no current take")?])?;
        let view = self.view(p, book)?;
        let target = view.blocks().find(|b| b.id == self.block_id).ok_or("unknown block")?;
        if target.match_previous.is_some() {
            let previous = alignment::match_previous(&view, target)?;
            alignment::recording(p, pid, &previous)?;
            if previous.take.duration > reference_limit_for(p, view.engine_of(target)) + 0.5 {
                return Err("reference too long".into());
            }
        }
        let key = block_identity(p, &view, target)?.into_render();
        Ok(digest(&json!([original, key, binding(p, pid, &view, &self.block_id, &[])?])))
    }

    pub(in crate::speech) fn run(
        self, p: &SpeechPaths, pid: &str, revision: u64, expected: String, progress: &dyn Fn(Value),
    ) -> Result<Value, String> {
        let _references = take_origin::ReferenceJob::default();
        let guard = || {
            check_cancelled()?;
            if app::project_revision_at(&p.workspace.join(pid))? != revision {
                return Err(t!("speech-fragment-edited"));
            }
            Ok(())
        };
        guard()?;
        let input = Inputs::read(p, pid)?;
        if input.snapshot != self.snapshot || self.prepare(p, pid, input.project.clone())? != expected {
            return Err(t!("speech-fragment-edited"));
        }
        let book = self.view(p, input.project.clone())?;
        let verify_trial = || -> Result<(), String> {
            guard()?;
            if self.match_previous.is_some() && self.prepare(p, pid, input.project.clone())? != expected {
                return Err(t!("speech-fragment-edited"));
            }
            Ok(())
        };
        let id = &self.block_id;
        let b = book.blocks().find(|b| b.id == *id).ok_or("unknown block")?;
        let first = last_attempt(b, 1)?;
        let mut attempt = first;
        let (take, audio, snapshot) = loop {
            guard()?;
            progress(json!({"type":"progress","stage":"speech_synth","block":id}));
            verify_trial()?;
            let mut batch = KeyBatch::new(p, &book)?;
            let (identity, snapshot) = batch.attempt_identity(b);
            let snapshot = snapshot?;
            let entries: Vec<_> = batch.compiled.slots.iter().map(|slot| slot.entry.clone()).collect();
            let (samples, _, mut take) = render_local_attempt(p, pid, &book, b, attempt, &entries, snapshot.as_ref())?;
            if let Some(selected) = &snapshot {
                selected.verify(book.engine_of(b), render_preset(&book, b), &take.engine)?;
            }
            verify_trial()?;
            take.key = identity.into_render();
            take.n = attempt;
            take.file = format!("{}.flac", uuid::Uuid::new_v4().simple());
            if !self.check {
                break (take, temporary_flac(&samples, SR, &guard).map_err(|e| e.to_string())?, snapshot);
            }
            progress(json!({"type":"progress","stage":"speech_qc","block":id}));
            let (audio, qc) = checked(p, &book, b, &take, &samples, &guard)?;
            verify_trial()?;
            if !qc.ok() && attempt == first {
                attempt = attempt.checked_add(1).ok_or("attempt overflow")?;
                continue;
            }
            take.qc = Some(qc);
            break (take, audio, snapshot);
        };
        guard()?;
        let mut take = take;
        let dir = takes_dir(p, pid);
        let mut staged = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
        take.bytes = std::io::copy(&mut std::fs::File::open(audio.path()).map_err(|e| e.to_string())?, &mut staged)
            .map_err(|e| e.to_string())?;
        audio.verify_encoded(|| guard().map_err(FlacError::Cancelled)).map_err(|e| e.to_string())?;
        if hash(staged.path())? != hash(audio.path())? { return Err("candidate changed".into()); }
        if self.match_previous.is_some() {
            take.alignment_trial = Some(sp::AlignmentTrial {
                link: b.match_previous.clone(), inputs: expected.clone(), audio: hash(staged.path())?,
            });
        }
        let result = json!({"block_id":id,"take":take.n,"check":take.qc});
        let mut published = None;
        let commit = app::with_exact_project_revision(revision, || storage::try_edit(&p.workspace, pid, |fresh| {
            if self.prepare(p, pid, fresh.clone())? != expected || block_identity(p, &book, b)?.into_render() != take.key {
                return Err(t!("speech-fragment-edited"));
            }
            if let Some(selected) = &snapshot {
                selected.verify(book.engine_of(b), render_preset(&book, b), &take.engine)?;
            }
            let target = fresh.block_mut(id).ok_or("unknown block")?;
            check_cancelled()?;
            let path = dir.join(&take.file);
            staged.persist_noclobber(&path).map_err(|e| e.to_string())?;
            published = Some(path);
            target.takes.push(take);
            check_cancelled()
        }));
        if let Err(error) = commit {
            if let Some(path) = published {
                std::fs::remove_file(path).map_err(|e| format!("{error}; candidate cleanup: {e}"))?;
            }
            return Err(error);
        }
        Ok(result)
    }
}

pub(in crate::speech) fn verify_trial(
    p: &SpeechPaths, pid: &str, book: &SpeechProject, block: &Block, number: u32,
) -> Result<(), String> {
    let take = block.takes.iter().find(|t| t.n == number).ok_or("missing candidate")?;
    let Some(trial) = &take.alignment_trial else { return Ok(()) };
    if !sp::recording_file(&take.file) || hash(&takes_dir(p, pid).join(&take.file))? != trial.audio {
        return Err(t!("speech-fragment-edited"));
    }
    let mut original = book.clone();
    original.block_mut(&block.id).ok_or("missing candidate")?.takes.retain(|t| t.n != number);
    let request = Candidate {
        snapshot: String::new(), block_id:block.id.clone(), voice:None, rate:None,
        match_previous:Some(trial.link.is_some()), check:false,
    };
    if request.prepare(p, pid, original.clone())? != trial.inputs {
        return Err(t!("speech-fragment-edited"));
    }
    let view = request.view(p, original)?;
    let target = view.blocks().find(|b| b.id == block.id).ok_or("missing target")?;
    if target.match_previous != trial.link || block_identity(p, &view, target)?.into_render() != take.key {
        return Err(t!("speech-fragment-edited"));
    }
    if trial.link.is_some() {
        let previous = alignment::match_previous(&view, target)?;
        if Some(alignment::recording(p, pid, &previous)?) != take.matched_audio {
            return Err(t!("speech-fragment-edited"));
        }
    }
    Ok(())
}

fn checked(
    p: &SpeechPaths, book: &SpeechProject, b: &Block, take: &Take, samples: &[f32], guard: &dyn Fn() -> Result<(), String>,
) -> Result<(TemporaryFlac, crate::audio::qc::Check), String> {
    use app::recognition;
    let model = recognition::CheckModel::selected(&p.repo_root, &p.models_root)?;
    model.supports(&recorded_language(book, b, take), true)?;
    tts_host::make_room(&p.models_root);
    let verify = || { guard()?; model.verify(&p.repo_root, &p.models_root, true) };
    qc_shared::check_candidate(p, book, b, take, samples, &verify,
        |file, lang| {
            let files = [(file.to_owned(), lang.to_owned(), b.id.clone())];
            model.transcribe(&p.models_root, &files, &verify)?.pop().transpose()
        },
        |_, pcm| crate::engines::vad::probabilities(&p.models_root, pcm),
        |file, lang| recognition::second_opinion(&p.repo_root, &p.models_root, file, lang),
        |file, voice| {
            let mut emb = dub_faces::VoiceEmbedder::load(&dub_faces::wespeaker_path(&p.models_root)).map_err(|e| e.to_string())?;
            let mut refs = BTreeMap::new();
            let (_, vector) = SimilarityReference::read(p, voice)?.0.embedding(p, &mut refs, |path| voice_embedding(&mut emb, path))?;
            let actual = voice_embedding(&mut emb, file)?;
            Ok(actual.iter().zip(vector).map(|(a,b)| *a as f64 * *b as f64).sum())
        },
    ).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn only_the_new_take_is_published_and_a_racing_edit_wins() {
        for race in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (p, pid, _) = manual_choice_tests::fixture(root.path());
            let dir = takes_dir(&p, &pid);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("original-1.flac"), b"original").unwrap();
            crate::speech::edit(&p.workspace, &pid, |book| {
                let b = book.block_mut("line").unwrap();
                b.review = "approved".into();
                b.approved_take = b.active;
                b.pinned = b.active;
            }).unwrap();
            let input = Inputs::read(&p, &pid).unwrap();
            let revision = app::project_revision_at(&p.workspace.join(&pid)).unwrap();
            let request = Candidate { snapshot:input.snapshot, block_id:"line".into(), voice:None, rate:None, match_previous:None, check:false };
            let expected = request.prepare(&p, &pid, input.project.clone()).unwrap();
            let calls = Rc::new(Cell::new(0));
            let workspace = p.workspace.clone();
            let project = pid.clone();
            manual_choice_tests::mock_render(&calls, move || {
                if race {
                    crate::speech::edit(&workspace, &project, |book| book.block_mut("line").unwrap().text = "Edited.".into()).unwrap();
                }
            });
            let result = request.run(&p, &pid, revision, expected, &|_| {});
            assert_eq!(calls.get(), 1);
            let mut saved = crate::speech::load(&p.workspace, &pid).unwrap();
            let block = saved.block_mut("line").unwrap();
            if race {
                assert!(result.is_err());
                assert_eq!(block.text, "Edited.");
                assert_eq!(block.takes.len(), 2);
                assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
            } else {
                assert_eq!(result.unwrap()["take"], 3);
                let new = block.takes.pop().unwrap();
                assert!(dir.join(new.file).is_file());
                assert_eq!(json!(saved), json!(input.project));
            }
            assert_eq!(app::project_revision_at(&p.workspace.join(&pid)).unwrap(), revision + 1);
        }
    }
}
