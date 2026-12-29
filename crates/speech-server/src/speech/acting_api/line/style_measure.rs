use super::*;
use crate::audio::media::acting_process::{content_digest, FlacError};
use crate::performance::features::{Missing, StyleReport, Tone, VERSION};
use crate::performance::types::{digest, Availability, PerformanceSample, Purpose};
use crate::speech::{self, acting::{raw_take::{Native, Reader}, style}, storage};
use std::path::Path as FilePath;

fn fingerprint(path: &FilePath, cancelled: &dyn Fn() -> bool) -> Result<blake3::Hash, String> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err("request_conflict".into());
    }
    content_digest(path, || {
        if cancelled() { Err(FlacError::Cancelled("cancelled".into())) } else { Ok(()) }
    }).map_err(|_| "acting_unavailable".into())
}

fn selected(
    sample: &PerformanceSample, id: &str, rev: u32, storage: Storage, action: &Measure,
) -> Result<(), String> {
    if sample.id != id || sample.rev != rev || sample.storage != storage || !sample.consent
        || sample.purpose != Purpose::Style || sample.check().is_err()
        || sample.audio.from != action.from || sample.audio.to != action.to
        || !(8000..=96000).contains(&sample.audio.sample_rate)
        || action.from >= action.to || action.to - action.from > 120 * sample.audio.sample_rate
        || (storage != Storage::Project && sample.availability != Availability::Detached)
    {
        return Err("request_conflict".into());
    }
    Ok(())
}

pub(super) fn run(
    state: &AppState, headers: &HeaderMap, access: &Access, revision: u64, ticket: &Ticket,
    action: Measure, disconnected: impl Fn() -> bool,
) -> Result<StyleReport, String> {
    let (pid, block) = access.target();
    let cancelled = || disconnected() || crate::jobs::check_cancelled().is_err()
        || access.verify(state, headers).is_err();
    let reader = Reader { state, headers, access, cancelled: &disconnected };
    access.check_target(state, headers, Purpose::Style, None)?;
    let book = speech::load(&state.workspace, pid)?;
    if app::project_revision_at(&state.workspace.join(pid))? != revision {
        return Err(app::PROJECT_CHANGED.into());
    }
    let cut = [action.from as usize, action.to as usize];
    let captures = &state.acting_leases.captures;
    let mut temporary = None;
    let mut media = None;
    let mut source = None;
    let (native, tone, observation) = match &action.source {
        Source::Sample { sample_id, rev, storage } => {
            storage::check_sample_id(sample_id).map_err(|_| "bad_request")?;
            if action.save_parameters && *storage == Storage::Session {
                return Err("bad_request".into());
            }
            let (sample, native) = if *storage == Storage::Project {
                let mut matches = book.performance.iter().flat_map(|doc| doc.samples.iter().flatten())
                    .filter(|s| s.id == *sample_id);
                let sample = matches.next().ok_or("request_conflict")?;
                if matches.next().is_some() { return Err("request_conflict".into()); }
                selected(sample, sample_id, *rev, *storage, &action)?;
                storage::check_sample_metadata(sample)?;
                let dir = state.workspace.join(pid);
                let op = storage::operation_id(&dir, sample)?;
                if dir.join(format!(".remove-{op}")).try_exists().map_err(|_| "acting_unavailable")? {
                    return Err("request_conflict".into());
                }
                let path = dir.join(format!("performance-{op}.wav"));
                media = Some((path.clone(), fingerprint(&path, &cancelled)?));
                (sample.clone(), reader.private(sample)?)
            } else {
                let id = Uuid::parse_str(sample_id).map_err(|_| "bad_request")?;
                captures.with_confirmed(state, headers, access, id, |sample| {
                    selected(sample, sample_id, *rev, *storage, &action)
                })?;
                let (sample, pcm) = captures.take_signal(state, headers, pid.into(), revision, id,
                    block, action.role_id.as_deref())?;
                selected(&sample, sample_id, *rev, *storage, &action)?;
                temporary = Some(id);
                let rate = sample.audio.sample_rate;
                (sample, Native { pcm, rate, cut })
            };
            let tone = style::sample_tone(&sample);
            let observation = style::observation(pid, &sample)?;
            source = Some(sample);
            (native, tone, observation)
        }
        Source::Take { take } => {
            if action.save_parameters { return Err("bad_request".into()); }
            let line = book.blocks().find(|b| b.id == block).ok_or("request_conflict")?;
            if speech::project::approved_number(line) != Some(*take) || line.approved_take_inferred
                || line.approved_take != Some(*take)
            {
                return Err("request_conflict".into());
            }
            let saved = line.takes.iter().find(|t| t.n == *take).ok_or("request_conflict")?;
            if saved.pending_recording.is_some() || !speech::project::recording_file(&saved.file) {
                return Err("request_conflict".into());
            }
            let dir = speech::jobs::takes_dir(&speech::api::paths(state), pid);
            if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) { return Err("request_conflict".into()); }
            let path = dir.join(&saved.file);
            let hash = fingerprint(&path, &cancelled)?;
            media = Some((path, hash));
            let native = reader.take(*take, cut)?;
            let tone = saved.spoken_lang.as_deref().map(style::tone).unwrap_or(Tone::Review);
            let observation = digest(&serde_json::to_string(&(VERSION, pid, block, take, saved.created,
                &saved.key, hash.to_string(), cut, native.rate)).map_err(|e| e.to_string())?);
            (native, tone, observation)
        }
    };
    drop(book);
    let report = style::measure(native, &observation, tone, action.include_pitch, cancelled)
        .map_err(|reason| match reason {
            Missing::Cancelled => "acting_forbidden",
            _ => "bad_request",
        })?;
    access.check_target(state, headers, Purpose::Style, None)?;
    if let Some((path, hash)) = media {
        if fingerprint(&path, &cancelled)? != hash { return Err("request_conflict".into()); }
    }
    let publish = || storage::with_writer(&state.workspace, pid, revision, |current| {
        if cancelled() { return Err("acting_forbidden".into()); }
        if let Some(sample) = source.as_ref().filter(|s| s.storage == Storage::Project) {
            let dir = state.workspace.join(pid);
            let op = storage::operation_id(&dir, sample)?;
            if dir.join(format!(".remove-{op}")).try_exists().map_err(|_| "acting_unavailable")?
                || !current.performance.iter().flat_map(|d| d.samples.iter().flatten()).any(|s| s == sample)
            {
                return Err("request_conflict".into());
            }
        }
        ticket.commit_locked(state, || {
            if disconnected() { return Err("request_conflict".into()); }
            if action.save_parameters {
                style::save(&state.workspace, pid, current, source.as_ref().ok_or("bad_request")?, &report)?;
            }
            Ok(())
        })
    });
    if let Some(id) = temporary {
        captures.with_confirmed(state, headers, access, id, |sample| {
            if Some(sample) != source.as_ref() { return Err("request_conflict".into()); }
            publish()
        })?;
    } else {
        publish()?;
    }
    Ok(report)
}
