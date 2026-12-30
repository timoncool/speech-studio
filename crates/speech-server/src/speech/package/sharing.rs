use super::{export_project, portable, Export, SpeechPaths, SpeechProject};
use crate::speech::storage;

pub(in crate::speech) fn pack(
    paths: &SpeechPaths, pid: &str, audio: bool, expected: Option<u64>,
) -> Result<(String, u64), String> {
    let revision = match expected {
        Some(rev) => rev,
        None => crate::app::project_revision_at(&paths.workspace.join(pid))?,
    };
    let project = storage::with_writer(&paths.workspace, pid, revision, |book| Ok(book.clone()))?;
    export_project(paths, pid, project, audio, Export::Sharing(revision))
}

pub(super) fn redact(book: &mut SpeechProject, audio: bool) {
    book.key.clear();
    book.ipa_annotations = None;
    book.pinyin_receipts.clear();
    book.director = Default::default();
    book.settings.drama_ipa_mode = None;
    book.settings.cloud_values.clear();
    book.settings.params.voxcpm_adapter = Default::default();
    for params in book.cast_params.values_mut() {
        params.voxcpm_adapter = Default::default();
    }
    for rule in &mut book.dictionary {
        rule.note.clear();
    }
    if !audio {
        book.tracks.clear();
    }
    for clip in book.tracks.iter_mut().flat_map(|track| &mut track.clips) {
        clip.source = None;
    }

    portable::visit(book, String::clear);
    for voice in book.settings.voice.iter_mut().chain(book.settings.lang_voices.values_mut())
        .chain(book.cast.values_mut()).chain(std::iter::once(&mut book.settings.cloud_voice)) {
        remove_reference(voice);
    }
    book.settings.voice = book.settings.voice.take().filter(|name| !name.is_empty());
    book.settings.lang_voices.retain(|_, name| !name.is_empty());
    book.cast.retain(|_, name| !name.is_empty());
    for block in book.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
        block.own_ref = None;
        if let Some(voice) = &mut block.voice {
            remove_reference(voice);
        }
        block.voice = block.voice.take().filter(|name| !name.is_empty());
        if let Some(params) = &mut block.params {
            params.voxcpm_adapter = Default::default();
        }
        block.error = None;
        block.note.clear();
        block.word_notes.retain_mut(|word| {
            word.note.clear();
            !word.marker.is_empty()
        });
        block.ab.clear();
        for take in &mut block.takes {
            remove_reference(&mut take.voice);
            take.origin = None;
            take.drama_ipa_receipt = None;
            take.comparison = None;
            take.key_recording = None;
            take.metadata_recording = None;
            take.recording_rename = None;
        }
    }
    if let Some(doc) = &mut book.performance {
        for role in doc.characters.iter_mut().flatten() {
            role.calibrations.clear();
        }
        for style in doc.styles.iter_mut().flatten() {
            for feature in style.features.values_mut() {
                feature.observations.clear();
            }
        }
        for plan in doc.plans.iter_mut().flatten() {
            plan.provenance.clear();
            // Historical plans require a nonempty voice ID and fixed-width fingerprints.
            plan.voice_id = "detached".into();
            plan.snapshot.voice_fingerprint = "0".repeat(64);
            if let Some(previous) = &mut plan.snapshot.transition.previous {
                previous.voice_fingerprint = "0".repeat(64);
            }
        }
        for take in doc.takes.iter_mut().flatten() {
            take.reproducible = false;
        }
    }
}

fn remove_reference(voice: &mut String) {
    if voice.trim_start().get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("ref:")) {
        voice.clear();
    }
}

fn check_metadata(value: &str) -> Result<(), String> {
    let value = value.trim_start();
    if value.starts_with(['/', '\\']) || value.contains('\\')
        || value.get(..5).is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
        || value.as_bytes().windows(3).enumerate().any(|(i, part)| {
            (i == 0 || !value.as_bytes()[i - 1].is_ascii_alphanumeric())
                && part[0].is_ascii_alphabetic() && &part[1..] == b":/"
        })
    {
        return Err("absolute path in package metadata".into());
    }
    Ok(())
}

pub(super) fn check_paths(book: &SpeechProject) -> Result<(), String> {
    // media::resources validates the actual files. Prose and reading revisions are not paths.
    let settings = &book.settings;
    for value in [&book.name, &settings.engine, &settings.cloud_model, &settings.cloud_voice,
        &settings.export_name, &settings.clip_name, &settings.lang] {
        check_metadata(value)?;
    }
    for value in settings.voice.iter().chain(settings.lang_voices.keys()).chain(settings.lang_voices.values())
        .chain(book.cast.keys()).chain(book.cast.values()).chain(book.cast_engines.values())
        .chain(book.cast_engines.keys()).chain(book.cast_params.keys()).chain(book.characters.keys())
        .chain(book.cast_fx.keys()).chain(book.cast_fx.values())
        .chain(book.reading_revisions.keys()) {
        check_metadata(value)?;
    }
    if let Some(meta) = &book.book {
        check_metadata(&meta.author)?;
        check_metadata(&meta.title)?;
    }
    for rule in &book.dictionary {
        check_metadata(&rule.id)?;
    }
    for track in &book.tracks {
        check_metadata(&track.id)?;
        check_metadata(&track.name)?;
        for clip in &track.clips {
            check_metadata(&clip.id)?;
            check_metadata(&clip.label)?;
        }
    }
    for chapter in &book.chapters {
        check_metadata(&chapter.id)?;
        for block in &chapter.blocks {
            check_metadata(&block.id)?;
            check_metadata(&block.speaker)?;
            for value in block.voice.iter().chain(block.engine.iter()) {
                check_metadata(value)?;
            }
            if let Some(link) = &block.match_previous {
                check_metadata(&link.source)?;
                check_metadata(&link.target)?;
            }
            for take in &block.takes {
                for value in [&take.engine, &take.voice, &take.source, &take.key] {
                    check_metadata(value)?;
                }
                for value in take.retried.iter().chain(&take.flawed) {
                    check_metadata(value)?;
                }
                if let Some(trial) = &take.alignment_trial {
                    check_metadata(&trial.inputs)?;
                    check_metadata(&trial.audio)?;
                    if let Some(link) = &trial.link {
                        check_metadata(&link.source)?;
                        check_metadata(&link.target)?;
                    }
                }
            }
        }
    }
    if let Some(doc) = &book.performance {
        for role in doc.characters.iter().flatten() {
            check_metadata(&role.id)?;
            check_metadata(&role.speaker)?;
        }
        for style in doc.styles.iter().flatten() {
            check_metadata(&style.id)?;
            check_metadata(&style.analyzer_version)?;
        }
        for sample in doc.samples.iter().flatten() {
            check_metadata(&sample.id)?;
        }
        for scene in doc.scenes.iter().flatten() {
            check_metadata(&scene.id)?;
        }
        for plan in doc.plans.iter().flatten() {
            let snapshot = &plan.snapshot;
            for value in [&plan.id, &plan.engine, &plan.adapter_version, &snapshot.project_id,
                &snapshot.block_id, &snapshot.original_key, &snapshot.proposed_key] {
                check_metadata(value)?;
            }
        }
        for take in doc.takes.iter().flatten() {
            check_metadata(&take.render_key)?;
            check_metadata(&take.target_key)?;
            check_metadata(&take.evaluator_version)?;
        }
    }
    Ok(())
}
