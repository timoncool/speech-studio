use super::*;
use crate::speech::{acting_api::PackageTicket, api::exports, archive_import, ipa_annotations, storage};
use crate::{app, AppState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::{fs, io::Cursor, path::Path};
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Groups {
    notes: bool,
    samples: bool,
    transcripts: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    audio: bool,
    personal: Operation,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Preview { request_id: String, expected_revision: u64, groups: Groups },
    Commit {
        request_id: String, expected_revision: u64, groups: Groups,
        preview_id: String, accepted_losses: Vec<String>, confirmed: bool,
    },
}

fn uuid(raw: &str) -> Result<Uuid, Response> {
    Uuid::parse_str(raw).ok().filter(|id| !id.is_nil() && id.to_string() == raw)
        .ok_or_else(|| error("bad_request"))
}

fn error(reason: &str) -> Response {
    let (status, code) = match reason {
        "acting_forbidden" => (StatusCode::FORBIDDEN, "acting_window_only"),
        "expired" => (StatusCode::GONE, "preview_expired"),
        "bad_request" => (StatusCode::BAD_REQUEST, "bad_request"),
        "save_failed" => (StatusCode::INTERNAL_SERVER_ERROR, "save_failed"),
        "acting_unavailable" => (StatusCode::SERVICE_UNAVAILABLE, "acting_unavailable"),
        _ => (StatusCode::CONFLICT, app::PROJECT_CHANGED),
    };
    app::refuse(status, code, "personal")
}

pub(in crate::speech) async fn handle(state: AppState, pid: String, headers: HeaderMap, body: Value) -> Response {
    let mut response = match execute(state, pid, headers, body).await {
        Ok(value) => Json(value).into_response(),
        Err(response) => response,
    };
    response.headers_mut().insert("cache-control", axum::http::HeaderValue::from_static("no-store"));
    response
}

async fn execute(state: AppState, pid: String, headers: HeaderMap, body: Value) -> Result<Value, Response> {
    if app::agent::by_agent(&headers) || app::current_actor() != "window:main" {
        return Err(error("acting_forbidden"));
    }
    let content = serde_json::to_vec(&body).map_err(|_| error("bad_request"))?;
    let Request { audio, personal } = serde_json::from_value(body).map_err(|_| error("bad_request"))?;
    let (id, revision, groups, commit) = match personal {
        Operation::Preview { request_id, expected_revision, groups } =>
            (uuid(&request_id)?, expected_revision, groups, None),
        Operation::Commit { request_id, expected_revision, groups, preview_id, accepted_losses, confirmed } => {
            if !confirmed { return Err(error("bad_request")); }
            (uuid(&request_id)?, expected_revision, groups, Some((uuid(&preview_id)?, accepted_losses)))
        }
    };
    if !groups.notes && !groups.samples && !groups.transcripts { return Err(error("bad_request")); }
    let ticket = match PackageTicket::begin(&state, &headers, pid.clone(), revision, id, &content)
        .map_err(error)? {
        Ok(ticket) => ticket,
        Err(replay) => return Ok(replay),
    };
    let paths = crate::speech::api::paths(&state);
    let inspect = {
        let state = state.clone();
        let root = paths.workspace.join(&pid);
        let pid = pid.clone();
        move || {
            ticket.verify(&state)?;
            storage::with_writer(&state.workspace, &pid, revision, |project| {
                ticket.verify(&state)?;
                let copy = project_copy(&root, project, audio, groups)?;
                let stamp = copy.stamp(revision)?;
                if let Some((preview, accepted)) = commit {
                    if accepted != copy.losses { return Err("request_conflict".into()); }
                    ticket.consume(&state, preview, stamp)?;
                    Ok(Ok((ticket, stamp)))
                } else {
                    let reply = json!({
                        "preview_id":Uuid::new_v4().to_string(), "revision":revision,
                        "groups":groups, "losses":copy.losses, "expires_at":ticket.expires_at()
                    });
                    ticket.publish(&state, reply.clone(), Some(stamp), || Ok(()))?;
                    Ok(Err(reply))
                }
            })
        }
    };
    let (ticket, stamp) = match app::joined(tokio::task::spawn_blocking(app::carry(inspect)).await)?
        .map_err(|e| error(&e))? {
        Err(preview) => return Ok(preview),
        Ok(approval) => approval,
    };
    let name = format!("personal-{}.speechproj", sp::new_id());
    let target = exports::choose(Some(name)).await?;
    app::joined(tokio::task::spawn_blocking(app::carry(move || {
        ticket.verify(&state)?;
        storage::with_writer(&state.workspace, &pid, revision, |project| {
            ticket.verify(&state)?;
            let Some(target) = target else {
                let reply = json!({"saved":false,"file":null,"bytes":0});
                ticket.publish(&state, reply.clone(), None, || Ok(()))?;
                return Ok(reply);
            };
            let copy = project_copy(&state.workspace.join(&pid), project, audio, groups)?;
            if copy.stamp(revision)? != stamp { return Err("request_conflict".into()); }
            let bytes = copy.encode()?;
            let scratch = crate::voices::checked_zip::private_stage(None)?;
            let isolated = SpeechPaths {
                workspace: scratch.path().join("workspace"),
                voices_dir: scratch.path().join("voices"),
                ..paths
            };
            prepare(&isolated, CheckedZip::package(Cursor::new(&bytes))?)?;
            let file = target.file_name().and_then(|s| s.to_str()).ok_or("save_failed")?;
            let reply = json!({"saved":true,"file":file,"bytes":bytes.len()});
            exports::save_safety::save_personal(&state.workspace, &target, &bytes, |publish| {
                if app::project_revision_at(&state.workspace.join(&pid))? != revision {
                    return Err("request_conflict".into());
                }
                ticket.publish(&state, reply.clone(), None, publish)
            })?;
            Ok(reply)
        })
    })).await)?.map_err(|e| error(&e))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Personal {
    version: u32,
    audio: bool,
    groups: Groups,
    assets: Vec<Asset>,
}

struct CopyData {
    requested_audio: bool,
    manifest: Personal,
    losses: Vec<String>,
    files: Vec<(String, Vec<u8>)>,
}

impl CopyData {
    fn stamp(&self, revision: u64) -> Result<[u8; 32], String> {
        let data = serde_json::to_vec(&(revision, self.requested_audio, &self.manifest, &self.losses))
            .map_err(|e| e.to_string())?;
        Ok(Sha256::digest(data).into())
    }

    fn encode(mut self) -> Result<Vec<u8>, String> {
        let mut metadata = Vec::new();
        serde_json::to_writer(Document::new(&mut metadata, true), &self.manifest).map_err(|e| e.to_string())?;
        self.files.push(("personal.json".into(), metadata));
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (path, bytes) in self.files {
            zip.start_file(path, options.large_file(bytes.len() >= u32::MAX as usize)).map_err(|e| e.to_string())?;
            zip.write_all(&bytes).map_err(|e| e.to_string())?;
        }
        Ok(zip.finish().map_err(|e| e.to_string())?.into_inner())
    }
}

fn clean(book: &mut SpeechProject, groups: Groups) {
    book.settings.cloud_values.clear();
    if !groups.notes { book.ipa_annotations = None; }
    for clip in book.tracks.iter_mut().flat_map(|track| &mut track.clips) {
        clip.source = None;
    }
    for block in book.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
        block.error = None;
        block.own_ref = None;
        for take in &mut block.takes { take.origin = None; }
    }
    if let Some(doc) = &mut book.performance {
        for role in doc.characters.iter_mut().flatten() { role.calibrations.clear(); }
        for style in doc.styles.iter_mut().flatten() {
            for feature in style.features.values_mut() { feature.observations.clear(); }
        }
        for plan in doc.plans.iter_mut().flatten() {
            plan.provenance.clear();
            // Frozen recipes require a hash even when voice identity is unavailable.
            plan.snapshot.voice_fingerprint = "0".repeat(64);
            if let Some(previous) = &mut plan.snapshot.transition.previous {
                previous.voice_fingerprint = "0".repeat(64);
            }
        }
        for take in doc.takes.iter_mut().flatten() { take.reproducible = false; }
        for sample in doc.samples.iter_mut().flatten() {
            sample.consent = false;
            sample.quality.clear();
            if !groups.transcripts { sample.transcript = None; }
        }
    }
}

fn document(book: &SpeechProject) -> Result<Vec<u8>, String> {
    #[derive(Serialize)]
    struct Stored<'a> {
        #[serde(flatten)]
        project: &'a SpeechProject,
        #[serde(skip_serializing_if = "Option::is_none")]
        ipa_annotations: Option<&'a ipa_annotations::Notes>,
    }
    let mut bytes = Vec::new();
    serde_json::to_writer(Document::new(&mut bytes, false), &Stored {
        project: book, ipa_annotations: book.ipa_annotations.as_ref(),
    }).map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn check_paths(value: &Value) -> Result<(), String> {
    let absolute = |s: &str| {
        let s = s.trim_start();
        s.starts_with(['/', '\\'])
            || s.as_bytes().windows(3).any(|part| part[0].is_ascii_alphabetic()
                && part[1] == b':' && matches!(part[2], b'/' | b'\\'))
    };
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if absolute(key) { return Err("absolute path".into()); }
                if key == "ipa" && item.as_str().is_some_and(|s| {
                    s.strip_prefix('/').and_then(|ipa| ipa.strip_suffix('/'))
                        .is_some_and(|ipa| !ipa.contains(['/', '\\', ':']))
                }) { continue; }
                check_paths(item)?;
            }
        }
        Value::Array(items) => for item in items { check_paths(item)?; },
        Value::String(s) if absolute(s) => return Err("absolute path".into()),
        _ => {}
    }
    Ok(())
}

fn project_copy(root: &Path, source: &SpeechProject, requested_audio: bool, groups: Groups) -> Result<CopyData, String> {
    use crate::performance::types::Availability;
    let mut book = source.clone();
    let mut losses = BTreeSet::new();
    let mut ids = BTreeSet::new();
    if groups.notes && book.ipa_annotations.is_none() { losses.insert("notes_unavailable"); }
    if book.blocks().any(|b| b.own_ref.is_some()) { losses.insert("own_reference_omitted"); }
    if !voices_of(&book).is_empty() { losses.insert("library_voices_not_embedded"); }
    let mut audio = requested_audio;
    if requested_audio {
        for (path, local) in media::resources(&book, true, VERSION)? {
            if path.starts_with("audio/") && !root.join(local).try_exists().map_err(|e| e.to_string())? {
                // Take selection, comparisons and recorded plans form a single history.
                losses.insert("audio_history_unavailable");
                audio = false;
                break;
            }
        }
    }
    let mut transcripts = 0;
    let conversions: BTreeSet<_> = book.performance.iter().flat_map(|doc| doc.plans.iter().flatten())
        .filter_map(|plan| plan.conversion.as_ref().map(|vc| &vc.sample_id)).collect();
    for sample in book.performance.iter().flat_map(|d| d.samples.iter().flatten()) {
        if !groups.samples { continue; }
        if audio && !groups.transcripts && conversions.contains(&sample.id) {
            losses.insert("conversion_requires_transcript");
            continue;
        }
        let available = sample.consent && sample.availability == Availability::Available
            && storage::check_sample_metadata(sample).is_ok();
        if !available {
            losses.insert("samples_unavailable");
            continue;
        }
        let op = storage::operation_id(root, sample)?;
        let file = root.join(format!("performance-{op}.wav"));
        if !file.try_exists().map_err(|e| e.to_string())? {
            losses.insert("samples_unavailable");
            continue;
        }
        ids.insert(sample.id.clone());
        if sample.transcript.is_some() { transcripts += 1; }
        else if groups.transcripts { losses.insert("transcripts_unavailable"); }
    }
    if groups.samples && ids.is_empty() { losses.insert("samples_unavailable"); }
    // A detached sample cannot carry a transcript in performance-v1.
    if groups.transcripts && transcripts == 0 { losses.insert("transcripts_unavailable"); }
    let mut files = Vec::new();
    performance::export(root, &mut book, audio, Some(&ids), &mut files)?;
    clean(&mut book, groups);
    if !audio { omit_audio(&mut book); }
    crate::speech::validate(&book)?;
    portable::validate_references(&book)?;
    for (name, local) in media::resources(&book, audio, VERSION)? {
        files.push((name, media::read(root, &local)?));
    }
    performance::target_observations(&mut book, &files)?;
    let bytes = document(&book)?;
    check_paths(&serde_json::from_slice(&bytes).map_err(|e| e.to_string())?)?;
    files.push(("project.json".into(), bytes));
    let assets: Vec<_> = files.iter().map(|(path, bytes)| Asset {
        path: path.clone(), size: bytes.len() as u64, sha256: sha(bytes),
    }).collect();
    validate_pending(&book, audio, &assets.iter().map(|a| (a.path.as_str(), a)).collect())?;
    Ok(CopyData {
        requested_audio,
        manifest: Personal { version: 1, audio, groups, assets },
        losses: losses.into_iter().map(str::to_owned).collect(), files,
    })
}

pub(super) fn import<R: Read + Seek>(
    paths: &SpeechPaths, archive: CheckedZip<R>,
) -> Result<(String, Vec<String>), String> {
    let (pid, stage, destination) = prepare(paths, archive)?;
    archive_import::coordinate_prepared(paths, &pid, stage, destination, |_| Ok(()))?;
    Ok((pid, Vec::new()))
}

fn prepare<R: Read + Seek>(
    paths: &SpeechPaths, mut archive: CheckedZip<R>,
) -> Result<(String, tempfile::TempDir, archive_import::Destination), String> {
    use crate::performance::types::Availability;
    let invalid = || t!("speechproj-not-a-package");
    let mut metadata = Vec::new();
    archive.copy("personal.json", Document::new(&mut metadata, true), None)?;
    let manifest: Personal = serde_json::from_slice(&metadata).map_err(|_| invalid())?;
    let groups = manifest.groups;
    if manifest.version != 1 || !(groups.notes || groups.samples || groups.transcripts) {
        return Err(invalid());
    }
    let declared: BTreeMap<_, _> = manifest.assets.iter().map(|a| (a.path.as_str(), a)).collect();
    if declared.len() != manifest.assets.len() || declared.len() + 1 != archive.names().len()
        || declared.contains_key("personal.json") || declared.keys().any(|path| !archive.names().contains(*path)) {
        return Err(invalid());
    }
    let project = declared.get("project.json").ok_or_else(invalid)?;
    let mut bytes = Vec::new();
    archive.copy("project.json", Document::new(&mut bytes, false), Some((project.size, &project.sha256)))?;
    let mut book: SpeechProject = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if book.version != SpeechProject::default().version || book.kind != sp::KIND
        || book.blocks().any(|block| crate::engines::get(book.engine_of(block)).is_none())
        || crate::engines::get(&book.settings.engine).is_none() {
        return Err(invalid());
    }
    clean(&mut book, groups);
    if !manifest.audio && book.blocks().any(|b| b.active.is_some() || b.pinned.is_some() || b.approved_take.is_some()) {
        return Err(invalid());
    }
    let pid = sp::new_id();
    if let Some(notes) = &book.ipa_annotations {
        notes.check_document(&book)?;
        let mut value = serde_json::to_value(notes).map_err(|_| invalid())?;
        value["pid"] = json!(pid);
        book.ipa_annotations = Some(serde_json::from_value(value).map_err(|_| invalid())?);
        ipa_annotations::validate(&pid, &book)?;
    }
    check_paths(&serde_json::from_slice(&document(&book)?).map_err(|_| invalid())?)?;
    portable::validate_references(&book)?;
    crate::speech::validate(&book)?;
    validate_pending(&book, manifest.audio, &declared)?;
    let resources = media::resources(&book, manifest.audio, VERSION)?;
    let selected: BTreeSet<_> = book.performance.iter().flat_map(|doc| doc.samples.iter().flatten())
        .filter(|sample| sample.availability == Availability::Available)
        .map(|sample| sample.id.clone()).collect();
    if !groups.samples && !selected.is_empty() { return Err(invalid()); }
    let mut expected = performance::attachments(&book, Some(&selected))?;
    expected.extend(resources.keys().cloned());
    expected.insert("project.json".into());
    if expected.len() != declared.len() || expected.iter().any(|key| !declared.contains_key(key.as_str())) {
        return Err(invalid());
    }
    fs::create_dir_all(&paths.workspace).map_err(|e| e.to_string())?;
    let stage = crate::voices::checked_zip::private_stage(Some(&paths.workspace))?;
    let root = stage.path().join(&pid);
    fs::create_dir(&root).map_err(|e| e.to_string())?;
    media::prepare(&root, &resources, &mut archive, &declared)?;
    performance::import(&root, &pid, &mut book, &mut archive, &declared, Some(&selected))?;
    if !book.dictionary.is_empty() {
        let dictionary = serde_json::to_vec(&book.dictionary).map_err(|_| invalid())?;
        crate::platform::fs::write_atomic(&root.join("dictionary.json"), &dictionary)?;
        book.dictionary.clear();
    }
    crate::platform::fs::write_atomic(&root.join("project.json"), &document(&book)?)?;
    storage::load(stage.path(), &pid).map_err(|_| invalid())?;
    let destination = archive_import::Destination::capture(paths, &root, None)?;
    Ok((pid, stage, destination))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_history_and_notes_survive_without_source_or_consent() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let paths = super::super::tests::paths(source.path());
        let dest = super::super::tests::paths(target.path());
        let ws = &paths.workspace;
        let (book, wav, local) = storage::performance_tests::recording(ws, "book");
        let sample = &book.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
        fs::create_dir(ws.join("book/takes")).unwrap();
        fs::write(ws.join("book/takes/one.wav"), b"history").unwrap();
        storage::with_writer(ws, "book", 1, |_| storage::save_samples(ws, "book", &book, &[(sample, &wav)])).unwrap();
        storage::edit_ipa(ws, "book", 2, ipa_annotations::Change::Create {
            source: ipa_annotations::Occurrence {
                block_id: "b17".into(), digest: crate::performance::types::digest("Same line twice"),
                from: 0, to: 4, expected: "Same".into(),
            },
            ipa: "private-ipa".into(),
        }).unwrap();
        let (public, _) = pack(&paths, "book", true).unwrap();
        let mut ordinary = CheckedZip::package(fs::File::open(ws.join("book/exports").join(public)).unwrap()).unwrap();
        let mut plain = Vec::new();
        ordinary.copy("project.json", &mut plain, None).unwrap();
        assert!(!String::from_utf8(plain).unwrap().contains("private-ipa"));
        assert!(!ordinary.names().iter().any(|name| name.starts_with("performance/")));
        drop(ordinary);
        let original = storage::load(ws, "book").unwrap();
        let groups = Groups { notes: true, samples: true, transcripts: true };
        let notes_only = project_copy(&ws.join("book"), &original, false,
            Groups { notes: true, samples: false, transcripts: false }).unwrap();
        assert_eq!(notes_only.files.len(), 1);
        let thin: SpeechProject = serde_json::from_slice(&notes_only.files[0].1).unwrap();
        assert!(thin.ipa_annotations.is_some());
        assert!(thin.blocks().all(|block| block.takes.is_empty()));
        assert!(thin.performance.as_ref().unwrap().samples.as_ref().unwrap()[0].transcript.is_none());
        let copy = project_copy(&ws.join("book"), &original, true, groups).unwrap();
        let bytes = copy.encode().unwrap();
        let mut zip = CheckedZip::package(Cursor::new(&bytes)).unwrap();
        let mut project = Vec::new();
        zip.copy("project.json", &mut project, None).unwrap();
        let json = String::from_utf8(project).unwrap();
        assert!(json.contains("private-ipa"));
        assert!(!json.contains(&original.acting_history("b17", 1).unwrap().1.snapshot.voice_fingerprint));
        assert!(!json.contains("line-asset"));
        let mut stored = Vec::new();
        zip.copy(&format!("performance/{}.wav", sha(sample.id.as_bytes())), &mut stored, None).unwrap();
        assert_eq!(stored, wav);
        fs::remove_file(local).unwrap();
        let missing = project_copy(&ws.join("book"), &original, true, groups).unwrap();
        assert!(missing.losses.iter().any(|s| s == "samples_unavailable"));
        drop(source);
        let (pid, added) = unpack(&dest, &bytes).unwrap();
        assert!(added.is_empty());
        let restored = storage::load(&dest.workspace, &pid).unwrap();
        let styles = &restored.performance.as_ref().unwrap().styles;
        assert_eq!(styles, &original.performance.as_ref().unwrap().styles);
        assert_eq!(ipa_annotations::current(&pid, &restored, "b17").unwrap()[0].ipa, "private-ipa");
        assert!(!restored.acting_history("b17", 1).unwrap().0.reproducible);
        let saved = &restored.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
        assert!(!saved.consent);
        assert_eq!(saved.transcript, sample.transcript);
        let dir = dest.workspace.join(&pid);
        let op = storage::operation_id(&dir, saved).unwrap();
        assert_eq!(fs::read(dir.join(format!("performance-{op}.wav"))).unwrap(), wav);
        assert_eq!(fs::read(dir.join("takes/one.wav")).unwrap(), b"history");
    }
}
