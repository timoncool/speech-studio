//! Speech project persistence; keeps the existing writer and revision ordering.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use super::ipa_annotations;
use super::stress_audition::pinyin_receipt::Receipt;
use super::project::{SpeechProject, KIND};
use crate::performance::types::{Availability, BlockBinding, Performance, PerformanceSample, Storage, TextRevision};
use crate::platform::fs::write_atomic;
use crate::platform::workspace::{is_pid, project_file as path};
use crate::text::pron_dict::Entry;
#[cfg(test)]
use serde_json::Value;

/// Словарь проекта лежит отдельным файлом: он бывает в сотню тысяч записей, а проект.json читается на каждый показ,
/// поэтому 40 МБ словаря внутри него превращали открытие проекта в десятки секунд.
const DICTIONARY_FILE: &str = "dictionary.json";
const PROJECT_FILE: &str = "project.json";
const PENDING: &str = "save.pending";

#[cfg(test)]
mod dictionary_lifecycle_tests;
#[cfg(test)]
pub(super) mod performance_tests;

fn dictionary_file(dir: &Path) -> PathBuf {
    dir.join(DICTIONARY_FILE)
}

type Digest = [u8; 32];

fn digest(bytes: &[u8]) -> Digest {
    *blake3::hash(bytes).as_bytes()
}

fn present(file: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(format!("{}: expected a regular file", file.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("{}: {error}", file.display())),
    }
}

#[cfg(test)]
static READS: LazyLock<Mutex<HashMap<PathBuf, usize>>> = LazyLock::new(Default::default);

#[cfg(test)]
impl crate::AppState {
    pub(crate) fn count_project_read(file: &Path) {
        if let Some(count) = READS.lock().unwrap().get_mut(file) {
            *count += 1;
        }
    }
}

#[cfg(test)]
pub(crate) async fn measured_list(state: crate::AppState, files: &[&Path]) -> axum::response::Response {
    use axum::extract::{Query, State};
    for file in files {
        READS.lock().unwrap().insert(file.to_path_buf(), 0);
    }
    let start = std::time::Instant::now();
    let response = crate::speech::http::list(State(state), Query(vec![])).await;
    let elapsed = start.elapsed();
    let counts: Vec<_> = files.iter().map(|file| READS.lock().unwrap().remove(*file).unwrap()).collect();
    eprintln!("list {files:?}: {counts:?} in {elapsed:?}");
    assert_eq!(counts, vec![1; files.len()], "{files:?} in {elapsed:?}");
    response
}

fn read_optional(file: &Path) -> Result<Option<Vec<u8>>, String> {
    if !present(file)? {
        return Ok(None);
    }
    #[cfg(test)]
    crate::AppState::count_project_read(file);
    fs::read(file).map(Some).map_err(|error| format!("{}: {error}", file.display()))
}

// A replacement can preserve both length and modification time, including after a restore.
static CACHE: Mutex<Vec<(Digest, Arc<Vec<Entry>>)>> = Mutex::new(Vec::new());

fn cached(key: Digest) -> Option<Arc<Vec<Entry>>> {
    let cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    cache.iter().find(|(hash, _)| *hash == key).map(|(_, entries)| entries.clone())
}

fn read_dictionary(dir: &Path, snapshot: &Recovery) -> Result<Option<Vec<Entry>>, String> {
    let file = dictionary_file(dir);
    let live;
    let bytes = match snapshot.get(&file) {
        Some(Some((bytes, _))) => bytes,
        Some(None) => return Ok(None),
        None => {
            live = read_optional(&file)?;
            let Some(bytes) = &live else { return Ok(None) };
            bytes
        }
    };
    let key = digest(bytes);
    if let Some(entries) = cached(key) {
        return Ok(Some((*entries).clone()));
    }
    let entries: Vec<Entry> = serde_json::from_slice(bytes).map_err(|e| format!("{}: {e}", file.display()))?;
    let copy = Arc::new(entries.clone());
    let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    cache.retain(|(hash, _)| *hash != key);
    cache.insert(0, (key, copy));
    cache.truncate(4);
    Ok(Some(entries))
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    old_project: Option<Digest>,
    old_dictionary: Option<Digest>,
    new_project: Digest,
    new_dictionary: Digest,
}

fn stage_dictionary(dir: &Path, entries: &[Entry], project: &[u8]) -> Result<Option<Pending>, String> {
    let file = dictionary_file(dir);
    let previous = read_optional(&file)?;
    let old_dictionary = previous.as_deref().map(digest);
    if (entries.is_empty() && previous.is_none())
        || old_dictionary.and_then(cached).is_some_and(|old| old.as_slice() == entries)
    {
        return Ok(None);
    }
    let bytes = serde_json::to_vec(entries).map_err(|e| e.to_string())?;
    let new_dictionary = digest(&bytes);
    if old_dictionary == Some(new_dictionary) {
        return Ok(None);
    }
    write_atomic(&file.with_extension("json.tmp"), &bytes)?;
    let document = dir.join(PROJECT_FILE);
    let original = read_optional(&document)?;
    if let Some(data) = &original {
        write_atomic(&document.with_extension("json.bak"), data)?;
    }
    if let Some(data) = &previous {
        write_atomic(&file.with_extension("json.bak"), data)?;
    }
    Ok(Some(Pending {
        old_project: original.as_deref().map(digest),
        old_dictionary,
        new_project: digest(project),
        new_dictionary,
    }))
}

impl Pending {
    fn record(&self, dir: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let record = [digest(&bytes).as_slice(), &bytes].concat();
        write_atomic(&dir.join(PENDING), &record)
    }

    fn read(dir: &Path) -> Result<Self, String> {
        let file = dir.join(PENDING);
        let bytes = fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let invalid = || format!("{}: invalid snapshot record", file.display());
        let (checksum, payload) = bytes.split_at_checked(32).ok_or_else(invalid)?;
        if checksum != digest(payload) {
            return Err(invalid());
        }
        serde_json::from_slice(payload).map_err(|e| format!("{}: {e}", file.display()))
    }
}

fn remove_file(file: &Path) -> Result<(), String> {
    match fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", file.display())),
    }
}

fn finish(dir: &Path) -> Result<(), String> {
    remove_file(&dir.join(PENDING))?;
    for name in ["project.json.tmp", "dictionary.json.tmp", "project.json.bak", "dictionary.json.bak"] {
        remove_file(&dir.join(name))?;
    }
    Ok(())
}

// Missing entry: keep the live file. None: the file did not exist before publication.
type Previous = Option<(Vec<u8>, fs::Metadata)>;

fn read_participant(file: &Path) -> Result<Previous, String> {
    if !present(file)? {
        return Ok(None);
    }
    let failed = |error: std::io::Error| format!("{}: {error}", file.display());
    let mut handle = fs::File::open(file).map_err(failed)?;
    #[cfg(test)]
    crate::AppState::count_project_read(file);
    let mut data = Vec::new();
    std::io::Read::read_to_end(&mut handle, &mut data).map_err(failed)?;
    Ok(Some((data, handle.metadata().map_err(failed)?)))
}

#[derive(Default)]
pub(super) struct Recovery {
    pub(super) pending: bool,
    defer_cleanup: bool,
    files: Vec<(PathBuf, Previous)>,
    // Validated live bytes are a read view, never a rollback write.
    live_document: Option<(PathBuf, Previous)>,
    document_error: std::cell::OnceCell<String>,
}

impl Recovery {
    pub(super) fn get(&self, path: &Path) -> Option<&Previous> {
        self.files.iter().chain(&self.live_document)
            .find(|(file, _)| file == path).map(|(_, previous)| previous)
    }

    fn read<T>(self, operation: impl FnOnce(&Self) -> Result<T, String>) -> Result<T, String> {
        let result = operation(&self)?;
        // A card may recover from a missing dictionary, but never from an invalid document.
        match self.document_error.into_inner() {
            Some(error) => Err(error),
            None => Ok(result),
        }
    }
}

fn recovery_plan(dir: &Path) -> Result<Recovery, String> {
    let pending = Pending::read(dir)?;
    let document = dir.join(PROJECT_FILE);
    let dictionary = dictionary_file(dir);
    let live = read_participant(&document)?;
    let project_hash = live.as_ref().map(|(bytes, _)| digest(bytes));
    let dictionary_hash = read_optional(&dictionary)?.as_deref().map(digest);
    if project_hash != pending.old_project && project_hash.is_some_and(|hash| hash != pending.new_project) {
        return Err(format!("{}: unrecognized snapshot", document.display()));
    }
    let mut recovery = Recovery { pending: true, ..Default::default() };
    // Cleanup removes even unused sidecars, including after a complete publication.
    let prior_rules = read_participant(&dictionary.with_extension("json.bak"))?;
    if prior_rules.as_ref().is_some_and(|(bytes, _)| Some(digest(bytes)) != pending.old_dictionary) {
        return Err(format!("{}: unrecognized snapshot", dictionary.with_extension("json.bak").display()));
    }
    let staged_rules = dictionary.with_extension("json.tmp");
    if read_optional(&staged_rules)?.is_some_and(|bytes| digest(&bytes) != pending.new_dictionary) {
        return Err(format!("{}: unrecognized snapshot", staged_rules.display()));
    }
    // A legacy logical snapshot does not prove that the other publication is legacy.
    let mut checked = std::collections::HashSet::new();
    let prior_document = read_participant(&document.with_extension("json.bak"))?;
    let staged_document = read_optional(&document.with_extension("json.tmp"))?;
    for (participant, old) in [
        (live.as_ref().map(|(bytes, _)| bytes), project_hash == pending.old_project && (project_hash != Some(pending.new_project)
            || dictionary_hash == pending.old_dictionary)),
        (prior_document.as_ref().map(|(bytes, _)| bytes), true),
        (staged_document.as_ref(), false),
    ] {
        let Some(bytes) = participant else { continue };
        let hash = digest(bytes);
        let (expected, rules, suffix) = if old {
            (pending.old_project, pending.old_dictionary, "json.bak")
        } else {
            (Some(pending.new_project), Some(pending.new_dictionary), "json.tmp")
        };
        if expected != Some(hash) {
            return Err(format!("{}: unrecognized snapshot", document.with_extension(suffix).display()));
        }
        if !checked.insert((hash, old)) { continue; }
        let mut book = serde_json::from_slice::<SpeechProject>(bytes)
            .map_err(|error| format!("invalid recovery document: {error}"))?;
        validate_notes(dir, &book)?;
        if !book.reading_revisions.is_empty() && book.performance.as_ref().is_none_or(Performance::is_empty) {
            return Err("reading_revisions without performance".into());
        }
        recovery.defer_cleanup |= book.performance.is_some();
        if book.performance.as_ref().is_some_and(|doc| !doc.is_empty()) {
            if book.dictionary.is_empty() {
                if let Some(required) = rules {
                    let file = if Some(required) == dictionary_hash {
                        dictionary.clone()
                    } else {
                        dictionary.with_extension(suffix)
                    };
                    let data = read_optional(&file)?.filter(|data| digest(data) == required)
                        .ok_or_else(|| format!("{}: missing or invalid recovery dictionary", file.display()))?;
                    book.dictionary = serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", file.display()))?;
                }
            }
            validate_loaded_document(dir, &mut book)?;
        }
    }
    let committed = project_hash == Some(pending.new_project) && dictionary_hash == Some(pending.new_dictionary);
    if committed || project_hash == pending.old_project {
        recovery.live_document = Some((document.clone(), live));
    }
    if committed {
        return Ok(recovery);
    }

    // Prove the entire old snapshot before changing either half. Keep both backups until
    // recovery itself can be interrupted and repeated with the same result.
    let mut restore = Vec::new();
    for (file, actual, old, new, backup) in [
        (document, project_hash, pending.old_project, pending.new_project, prior_document),
        (dictionary, dictionary_hash, pending.old_dictionary, pending.new_dictionary, prior_rules),
    ] {
        if actual == old {
            continue;
        }
        if actual.is_some_and(|hash| hash != new) {
            return Err(format!("{}: unrecognized snapshot", file.display()));
        }
        if old.is_some() && backup.is_none() {
            return Err(format!("{}: missing or invalid snapshot backup", file.with_extension("json.bak").display()));
        }
        restore.push((file, backup));
    }
    recovery.files = restore;
    Ok(recovery)
}

fn recover(dir: &Path) -> Result<(), String> {
    apply_recovery(dir, &recovery_plan(dir)?)
}

fn apply_recovery(dir: &Path, plan: &Recovery) -> Result<(), String> {
    restore_participants(dir, plan)?;
    finish(dir)
}

fn restore_participants(dir: &Path, plan: &Recovery) -> Result<(), String> {
    for (file, previous) in &plan.files {
        // The staged project still needs the new dictionary if recovery stops
        // after restoring the old dictionary but before clearing the marker.
        if file == &dictionary_file(dir) && present(&dir.join("project.json.tmp"))? {
            let staged = file.with_extension("json.tmp");
            if !present(&staged)? {
                if let Some(bytes) = read_optional(file)? {
                    write_atomic(&staged, &bytes)?;
                }
            }
        }
        match previous {
            Some((bytes, _)) => write_atomic(file, bytes)?,
            None => remove_file(file)?,
        }
    }
    Ok(())
}

fn writer_key(workspace: &Path, pid: &str) -> Result<PathBuf, String> {
    // Only the workspace (or its nearest existing ancestor) can be canonicalized:
    // the project directory may disappear and return while this writer is held.
    let failed = |error: std::io::Error| format!("{}: {error}", workspace.join(pid).display());
    let absolute = std::path::absolute(workspace).map_err(failed)?;
    for ancestor in absolute.ancestors() {
        let root = match ancestor.canonicalize() {
            Ok(root) => root,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(error)),
        };
        let mut key = root;
        for part in absolute.strip_prefix(ancestor).expect("ancestor of workspace").components() {
            if part == std::path::Component::ParentDir {
                key.pop();
            } else {
                key.push(part);
            }
        }
        key.push(pid);
        #[cfg(windows)]
        let key = PathBuf::from(key.to_string_lossy().to_lowercase());
        return Ok(key);
    }
    Err(format!("{}: cannot resolve workspace", workspace.join(pid).display()))
}

/// The operation runs under the writer and must not re-enter load, edit or save.
pub(super) fn with_project_lock<T>(
    workspace: &Path,
    pid: &str,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    with_snapshot_lock(workspace, pid, true, |_| operation())
}

pub(super) fn with_snapshot_lock<T>(
    workspace: &Path,
    pid: &str,
    allow_recovery: bool,
    operation: impl FnOnce(&Recovery) -> Result<T, String>,
) -> Result<T, String> {
    static WRITERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);
    if !is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    crate::AppState::check_import(workspace, pid)?;
    let key = writer_key(workspace, pid)?;
    let lock = WRITERS.lock().unwrap_or_else(|p| p.into_inner()).entry(key).or_default().clone();
    let _turn = lock.lock().unwrap_or_else(|p| p.into_inner());
    crate::AppState::check_import(workspace, pid)?;
    let dir = workspace.join(pid);
    if present(&dir.join(PENDING)).map_err(|error| format!("{}: {error}", dir.display()))? {
        crate::app::project_revision_at(&dir)?;
        let plan = recovery_plan(&dir).map_err(|error| format!("{}: {error}", dir.join(PENDING).display()))?;
        if !allow_recovery {
            return plan.read(operation);
        }
        // Validate the logical pair before publishing either half or removing its backups.
        let document = dir.join(PROJECT_FILE);
        let exists = match plan.get(&document) {
            Some(previous) => previous.is_some(),
            None => present(&document)?,
        };
        if exists {
            load_snapshot(workspace, pid, &plan)?;
        }
        apply_recovery(&dir, &plan)?;
    }
    Recovery::default().read(operation)
}

pub(super) fn recording_snapshot(workspace: &Path, pid: &str) -> Result<(SpeechProject, u64), String> {
    with_snapshot_lock(workspace, pid, false, |snapshot| {
        let revision = crate::app::project_revision_at(&workspace.join(pid))?;
        Ok((load_snapshot(workspace, pid, snapshot)?, revision))
    })
}

pub(super) fn require_revision(workspace: &Path, pid: &str, expected: u64) -> Result<(), String> {
    if crate::app::project_revision_at(&workspace.join(pid))? != expected {
        return Err(format!("{}: {}", crate::app::PROJECT_CHANGED, t!("speech-recording-edited")));
    }
    Ok(())
}

pub(super) fn edit_recording<T>(
    workspace: &Path, pid: &str, revision: u64,
    change: impl FnOnce(&mut SpeechProject) -> Result<T, String>,
) -> Result<T, String> {
    crate::app::RequestContext::with_exact_revision(revision, || {
        try_edit(workspace, pid, |project| {
            require_revision(workspace, pid, revision)?;
            change(project)
        })
    })
}

// Keep the returned handle through the document save. Only the content-addressed
// WAV can be shared; even identical audio must not replace a numbered take.
pub(super) fn publish_recording(
    staged: &Path, destination: &Path, digest: &str, created: &mut Option<PathBuf>,
) -> Result<crate::voices::RenderInput, String> {
    crate::voices::RenderInput::checked_audio(staged, digest)?;
    let shared = destination.file_name().is_some_and(|name| name == std::ffi::OsStr::new(&format!("{digest}.wav")));
    if !shared || !present(destination)? {
        // On Windows a second hard link shares delete-pending state with the
        // staging name. Move without replacement before opening the read pin.
        let private = tempfile::TempPath::try_from_path(staged).map_err(|e| format!("{}: {e}", staged.display()))?;
        match private.persist_noclobber(destination) {
            Ok(()) => *created = Some(destination.to_owned()),
            Err(e) if shared && e.error.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {}", destination.display(), e.error)),
        }
    }
    crate::voices::RenderInput::checked_audio(destination, digest)
}

pub(super) fn remove_unused_recording(workspace: &Path, pid: &str, path: &Path, digest: &str) -> Result<(), String> {
    with_write_snapshot(workspace, pid, |snapshot| {
        let project = load_snapshot(workspace, pid, snapshot)?;
        let file = path.file_name().and_then(|n| n.to_str()).ok_or("invalid recording name")?;
        let shared = project.blocks().any(|b| b.own_ref.as_ref().is_some_and(|r| r.file.eq_ignore_ascii_case(file))
            || b.takes.iter().any(|t| t.file.eq_ignore_ascii_case(file)));
        if !shared && present(path)?
            && crate::setup::sha256_file(path, &|| false).map_err(|e| e.to_string())?.as_deref() == Some(digest)
        {
            fs::remove_file(path).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}

pub fn load(workspace: &Path, pid: &str) -> Result<SpeechProject, String> {
    with_snapshot_lock(workspace, pid, false, |snapshot| {
        let dir = workspace.join(pid);
        crate::app::project_revision_at(&dir)?;
        let result = load_snapshot(workspace, pid, snapshot);
        if let Ok(project) = &result {
            retry_cleanup(&dir, project);
        }
        // Legacy dictionary transactions require eager cleanup, including a first
        // interrupted creation with no previous project. A V1 read is a view only.
        if !snapshot.defer_cleanup && present(&dir.join(PENDING))? {
            let document = dir.join(PROJECT_FILE);
            let absent = match snapshot.get(&document) {
                Some(previous) => previous.is_none(),
                None => !present(&document)?,
            };
            if absent || result.as_ref().is_ok_and(|book| book.performance.is_none() && book.reading_revisions.is_empty()) {
                recover(&dir)?;
            }
        }
        result
    })
}

pub(super) fn load_snapshot(workspace: &Path, pid: &str, snapshot: &Recovery) -> Result<SpeechProject, String> {
    let p = path(workspace, pid);
    let live;
    let text = match snapshot.get(&p) {
        Some(Some((bytes, _))) => std::str::from_utf8(bytes).map_err(|e| format!("{}: {e}", p.display()))?,
        Some(None) => return Err(t!("project-missing", pid = pid.to_string())),
        None => {
            #[cfg(test)]
            crate::AppState::count_project_read(&p);
            live = std::fs::read_to_string(&p).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    t!("project-missing", pid = pid.to_string())
                } else {
                    format!("{}: {e}", p.display())
                }
            })?;
            live.as_str()
        }
    };
    #[derive(serde::Deserialize)]
    struct Header {
        kind: Option<String>,
        #[serde(default)]
        pinyin_receipts: Vec<Receipt>,
    }
    if !text.trim_start().starts_with('{') {
        return Err(format!("project {pid} must be a JSON object"));
    }
    let header: Header = serde_json::from_str(text)
        .map_err(|e| format!("{}: invalid project header at {}:{}", p.display(), e.line(), e.column()))?;
    if header.kind.as_deref() != Some(KIND) {
        return Err(format!("project {pid} is not a speech project"));
    }
    let mut project: SpeechProject = serde_json::from_str(text).map_err(|e| format!("{}: {e}", p.display()))?;
    project.pinyin_receipts = header.pinyin_receipts;
    attach_verified_dictionary(&workspace.join(pid), &mut project, snapshot)?;
    Ok(project)
}

fn complete_directory(workspace: &Path, pid: &str) -> Result<PathBuf, String> {
    crate::AppState::check_import(workspace, pid)?;
    let dir = workspace.join(pid);
    if present(&dir.join(PENDING))? {
        return Err(format!("{}: incomplete project snapshot", dir.join(PENDING).display()));
    }
    Ok(dir)
}

/// Дописать словарь проекта из отдельного файла в уже разобранный проект. Непустой словарь внутри проекта.json —
/// запись старой версии, которая ещё не знает отдельного файла: ему и верим, а отдельный файл появится при первом
/// сохранении. Иначе словарь берётся из отдельного файла.
pub fn attach_dictionary(workspace: &Path, pid: &str, project: &mut SpeechProject) -> Result<(), String> {
    let dir = complete_directory(workspace, pid)?;
    // Snapshot and restore callers pass a project decoded via Value, which loses duplicate keys.
    // Recheck the locked document before attaching any external data, without re-entering load.
    let file = path(workspace, pid);
    let bytes = fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let strict: SpeechProject = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", file.display()))?;
    validate_notes(&dir, &strict)?;
    if project.ipa_annotations.is_some() && project.ipa_annotations != strict.ipa_annotations {
        return Err("IPA snapshot changed".into());
    }
    project.ipa_annotations = strict.ipa_annotations;
    if strict.performance != project.performance || strict.reading_revisions != project.reading_revisions {
        return Err(format!("{}: performance snapshot changed", file.display()));
    }
    attach_verified_dictionary(&dir, project, &Recovery::default())?;
    retry_cleanup(&dir, project);
    Ok(())
}

pub(super) fn attach_verified_dictionary(dir: &Path, project: &mut SpeechProject, snapshot: &Recovery) -> Result<(), String> {
    if project.dictionary.is_empty() {
        if let Some(entries) = read_dictionary(dir, snapshot)? {
            project.dictionary = entries;
        }
    }
    validate_loaded_document(dir, project).inspect_err(|error| {
        snapshot.document_error.get_or_init(|| error.clone());
    })
}

fn validate_notes(dir: &Path, project: &SpeechProject) -> Result<(), String> {
    let pid = dir.file_name().and_then(|s| s.to_str()).ok_or("missing project id")?;
    ipa_annotations::validate(pid, project)
}

fn validate_loaded_document(dir: &Path, project: &mut SpeechProject) -> Result<(), String> {
    validate_notes(dir, project)?;
    super::project::infer_approvals(project);
    for block in project.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
        block.own_ref_cleared = false;
    }
    let validation = if project.performance.is_some() {
        project.attached_root = dir.parent().and_then(Path::parent).map(Path::to_path_buf);
        validate_plan_origin(dir, project)
    } else {
        Ok(())
    };
    validation.and_then(|()| project.refresh_loaded_plans())
}

fn validate_snapshot(dir: &Path, project: &SpeechProject) -> Result<(), String> {
    if project.performance.is_none() {
        return project.validate_performance();
    }
    let root = dir.parent().and_then(Path::parent).ok_or("missing workspace root")?;
    project.validate_performance_in(Some(root), Some(&crate::app::models_root(root)))
}

// A take number can be reused. A trim changes playback, not the underlying recording.
struct Recording {
    unchecked_fragment: bool,
    file: String,
    approved: bool,
    approval_inferred: bool,
    cut: Option<[f64; 2]>,
    pending: Option<Box<super::project::Take>>,
    requires_verification: bool,
    source: String,
    created: u64,
    bytes: u64,
    duration: f64,
    text: Arc<str>,
    legacy_text: bool,
    spoken_text: Option<String>,
    spoken_lang: Option<String>,
    selected: Option<crate::performance::types::TextRevision>,
}

type Recordings = HashMap<String, HashMap<u32, Recording>>;

impl Recording {
    fn audio_identity(&self) -> Result<Digest, String> {
        let bytes = serde_json::to_vec(&(
            &self.file, &self.source, self.created, self.bytes, self.duration,
        )).map_err(|error| error.to_string())?;
        Ok(digest(&bytes))
    }
}

fn recorded_readings(doc: &crate::performance::types::Performance)
    -> HashMap<(&str, u32), &crate::performance::types::TextRevision>
{
    let plans: HashMap<_, _> = doc.plans.iter().flatten()
        .map(|plan| (&plan.id, &plan.snapshot.reading.selected)).collect();
    doc.takes.iter().flatten().filter_map(|entry| {
        let selected = *plans.get(&entry.plan_id)?;
        Some(((entry.block_id.as_str(), entry.take), selected))
    }).collect()
}

// Even a book without V1 can acquire its first reference to an existing recording.
fn recordings_before_edit(project: &SpeechProject) -> Recordings {
    let readings = project.performance.as_ref().map(recorded_readings);
    let referenced = project.performance.as_ref().map(super::project::referenced_takes);
    let mut recordings = HashMap::new();
    for block in project.blocks().filter(|b| !b.takes.is_empty()) {
        let approved = super::project::approved_number(block);
        let mut original = None;
        let mut takes = HashMap::new();
        for take in &block.takes {
            let text = if take.text.is_empty() {
                Arc::clone(original.get_or_insert_with(|| Arc::<str>::from(block.text.as_str())))
            } else {
                Arc::from(take.text.as_str())
            };
            takes.insert(take.n, Recording {
                // Trimming clears QC, but cannot make an already referenced
                // recording a provisional repair again.
                unchecked_fragment: take.source == "fragment" && take.qc.is_none()
                    && block.active != Some(take.n)
                    && !referenced.as_ref().is_some_and(|refs| refs.contains(&(block.id.as_str(), take.n))),
                file: take.file.clone(), source: take.source.clone(),
                approved: approved == Some(take.n), cut: take.cut,
                approval_inferred: block.approved_take_inferred,
                pending: (take.source == "own" && take.pending_recording.is_some() && !take.file.is_empty())
                    .then(|| Box::new(take.clone())),
                requires_verification: take.source == "own" && (take.pending_recording.is_some()
                    || take.qc.as_ref().is_some_and(|check| !check.ok())),
                created: take.created, bytes: take.bytes, duration: take.duration, text,
                legacy_text: take.text.is_empty() || take.text_inferred,
                spoken_text: take.spoken_text.clone(), spoken_lang: take.spoken_lang.clone(),
                selected: readings.as_ref().and_then(|map| map.get(&(block.id.as_str(), take.n))).copied().cloned(),
            });
        }
        recordings.insert(block.id.clone(), takes);
    }
    recordings
}

#[derive(PartialEq)]
enum WriteOrigin {
    Snapshot,
    Internal,
}

fn check_recordings(project: &mut SpeechProject, prior: &Recordings, origin: WriteOrigin) -> Result<(), String> {
    // An imported file cannot become a replacement just by editing its metadata.
    // Mandatory recognition also applies to recordings without a V1 reference.
    let protected: std::collections::HashSet<_> = prior.values().flat_map(|takes| takes.values())
        .filter(|recording| recording.requires_verification && !recording.file.is_empty())
        .map(|recording| recording.file.to_lowercase()).collect();
    for block in project.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
        let previous = prior.get(&block.id);
        // A legacy snapshot can omit the decision while changing the active take.
        // Restore the locked decision before checking its recording identity.
        if origin == WriteOrigin::Snapshot && block.review == "approved" {
            if let Some((&number, old)) = previous.and_then(|takes| takes.iter().find(|(_, take)| take.approved)) {
                if block.approved_take.is_none() && !block.approved_take_inferred {
                    block.approved_take = Some(number);
                    block.approved_take_inferred = old.approval_inferred;
                } else if block.approved_take_inferred && block.approved_take != Some(number) {
                    return Err(format!("block {}: inconsistent inferred approval", block.id));
                }
            } else if previous.is_some() && block.approved_take_inferred {
                return Err(format!("block {}: inconsistent inferred approval", block.id));
            }
        }
        let approved = super::project::approved_number(block);
        for take in &mut block.takes {
            let old = previous.and_then(|takes| takes.get(&take.n));
            // Changing the slot must not detach the file from its recognition job.
            if !protected.is_empty() && protected.contains(&take.file.to_lowercase())
                && old.is_none_or(|stored| !stored.file.eq_ignore_ascii_case(&take.file))
            {
                return Err(format!("block {} take {}: renumbered unverified recording", block.id, take.n));
            }
            let Some(old) = old else { continue };
            // Approval belongs to the audio heard, not to its slot. A replacement
            // may reuse either the number alone or both the number and filename.
            let changed_audio = old.file != take.file || old.source != take.source
                || old.created != take.created || old.bytes != take.bytes || old.duration != take.duration;
            let producer_reuse = origin == WriteOrigin::Internal && old.source == "own" && take.source != "own"
                && old.file == take.file && !take.file.is_empty();
            if approved == Some(take.n) && (producer_reuse || (old.approved && (changed_audio || old.cut != take.cut))) {
                if origin == WriteOrigin::Snapshot {
                    return Err(format!("block {} take {}: approval refers to a replaced recording", block.id, take.n));
                }
                block.review.clear();
                block.approved_take = None;
                block.approved_take_inferred = false;
            }
            // A producer can reuse an import's slot and filename for new audio.
            // This exemption never applies to historical references checked below.
            if producer_reuse {
                take.pending_recording = None;
                take.qc = None;
                continue;
            }
            if old.source == "own" && !old.file.is_empty() && old.file.eq_ignore_ascii_case(&take.file)
                && changed_audio
            {
                return Err(format!("block {} take {}: inconsistent metadata for stored recording", block.id, take.n));
            }
            if let Some(pending) = old.pending.as_deref().filter(|p| p.file == take.file) {
                // Recognition and rollback both compare the original cut.
                let mut expected = pending.clone();
                if origin == WriteOrigin::Internal {
                    if let Some((from, to)) = &project.voice_rename {
                        if expected.voice == *from {
                            expected.voice.clone_from(to);
                        }
                        // The queued recognition and its rollback still identify
                        // this audio by the key captured before the library rename.
                        take.key.clone_from(&expected.key);
                    }
                }
                if origin == WriteOrigin::Internal && take.pending_recording.is_none() {
                    expected.pending_recording = None;
                    expected.qc.clone_from(&take.qc);
                }
                if *take != expected {
                    return Err(format!("block {} take {}: pending recording identity changed", block.id, take.n));
                }
            }
        }
    }
    let Some(doc) = &project.performance else { return Ok(()) };
    let referenced = super::project::referenced_takes(doc);
    let readings = recorded_readings(doc);
    let files: std::collections::HashSet<_> = prior.values().flat_map(|takes| takes.values())
        .filter(|recording| !recording.file.is_empty())
        .map(|recording| recording.file.to_lowercase()).collect();
    for block in project.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
        let old = prior.get(&block.id);
        for take in &mut block.takes {
            if !referenced.contains(&(block.id.as_str(), take.n)) {
                continue;
            }
            let Some(recording) = old.and_then(|takes| takes.get(&take.n)) else {
                if take.source == "fragment" && take.qc.is_none() && block.active != Some(take.n) {
                    return Err("performance cannot reference a pending recording".into());
                }
                if files.contains(&take.file.to_lowercase()) {
                    return Err("performance history refers to a renumbered recording".into());
                }
                continue;
            };
            if recording.unchecked_fragment && (origin == WriteOrigin::Snapshot || take.qc.is_none()) {
                return Err("performance cannot reference a pending recording".into());
            }
            if let (Some(selected), Some(&next)) =
                (&recording.selected, readings.get(&(block.id.as_str(), take.n)))
            {
                if selected != next {
                    return Err("historical selected reading changed".into());
                }
            }
            // An older snapshot may omit the explicit empty transcript that prevents
            // reconstruction from an inferred original. Never replace recorded words.
            if recording.legacy_text && recording.spoken_text.as_deref() == Some("")
                && take.spoken_text.is_none()
            {
                take.spoken_text = Some(String::new());
            }
            let empty_inference = recording.legacy_text && recording.spoken_text.is_none()
                && take.text_inferred && take.spoken_text.as_deref() == Some("");
            if recording.file != take.file || recording.source != take.source
                || recording.created != take.created || recording.bytes != take.bytes
                || recording.duration != take.duration
                || (!empty_inference && recording.spoken_text != take.spoken_text)
                || recording.spoken_lang != take.spoken_lang
                || (!recording.legacy_text && (take.text.is_empty() || take.text_inferred))
                || (!take.text.is_empty() && recording.text.as_ref() != take.text)
            {
                return Err("performance history refers to a replaced recording".into());
            }
            // Freeze the verified legacy source before the block stops carrying it.
            if take.text.is_empty() && recording.text.as_ref() != block.text {
                if recording.text.is_empty() {
                    return Err("no recorded text for the previous reading".into());
                }
                take.text = recording.text.to_string();
            }
            take.text_inferred = recording.legacy_text && !take.text.is_empty();
        }
    }
    Ok(())
}

// A global rule may have disappeared since the submitted view was loaded.
// Only restore a hidden choice that still exists on disk.
fn retained_languages(stored: &SpeechProject, submitted: &SpeechProject) -> Vec<BlockBinding> {
    let mut suspended = stored.suspended_languages.clone();
    if !submitted.suspended_language_blocks.is_empty() {
        let current: HashMap<_, _> = stored.performance.iter()
            .flat_map(|doc| doc.bindings.iter().flatten())
            .map(|binding| (&binding.block_id, binding)).collect();
        for id in &submitted.suspended_language_blocks {
            if let Some(&binding) = current.get(id) {
                if binding.language_plan.is_some() {
                    suspended.push(binding.clone());
                }
            }
        }
    }
    suspended
}

/// Записать проект через ревизии (кто сохранил — окно, агент, задача — узнают все окна).
pub fn save(workspace: &Path, pid: &str, project: &SpeechProject) -> Result<(), String> {
    with_write_snapshot(workspace, pid, |snapshot| {
        save_snapshot(workspace, pid, project, snapshot, Media::None)
    })
}

pub(super) fn with_write_snapshot<T>(
    workspace: &Path, pid: &str, operation: impl FnOnce(&Recovery) -> Result<T, String>,
) -> Result<T, String> {
    crate::AppState::with_import_writer(workspace, pid, || {
        with_snapshot_lock(workspace, pid, false, operation)
    })
}

pub(super) fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn backup_legacy(dir: &Path, snapshot: &Recovery) -> Result<(), String> {
    let document = dir.join(PROJECT_FILE);
    let live;
    let bytes = match snapshot.get(&document) {
        Some(Some((data, _))) => data,
        Some(None) => return Err("missing legacy project".into()),
        None => {
            live = read_optional(&document)?.ok_or("missing legacy project")?;
            &live
        }
    };
    let mut original: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if original.get("dictionary").is_none_or(|entries| entries.as_array().is_some_and(Vec::is_empty)) {
        if let Some(entries) = read_dictionary(dir, snapshot)? {
            original["dictionary"] = serde_json::to_value(entries).map_err(|e| e.to_string())?;
        }
    }
    let data = serde_json::to_vec_pretty(&original).map_err(|e| e.to_string())?;
    let mut target = dir.join("project.before-performance-v1.json");
    if let Some(prior) = read_optional(&target)? {
        if prior == data { return Ok(()) }
        target = dir.join(format!("project.before-performance-v1.{}.json", sha256(&data)));
        if let Some(prior) = read_optional(&target)? {
            return if prior == data { Ok(()) } else { Err("migration backup collision".into()) };
        }
    }
    publish_new(&target, &data)
}

fn publish_new(target: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let failed = |error: std::io::Error| format!("{}: {error}", target.display());
    let mut staged = tempfile::NamedTempFile::new_in(target.parent().ok_or("missing project directory")?)
        .map_err(failed)?;
    staged.write_all(data).map_err(failed)?;
    staged.as_file().sync_all().map_err(failed)?;
    staged.persist_noclobber(target).map_err(|e| failed(e.error))?;
    Ok(())
}

tokio::task_local! { static SAMPLE_WRITER: PathBuf; }

pub(super) fn with_writer<R>(
    workspace: &Path, pid: &str, expected_revision: u64,
    operation: impl FnOnce(&SpeechProject) -> Result<R, String>,
) -> Result<R, String> {
    with_write_snapshot(workspace, pid, |snapshot| {
        crate::app::RequestContext::with_exact_revision(expected_revision, || {
            let observed = crate::app::project_revision_at(&workspace.join(pid))?;
            crate::app::RequestContext::with_exact_revision(observed, || {
                let current = load_snapshot(workspace, pid, snapshot)?;
                SAMPLE_WRITER.sync_scope(writer_key(workspace, pid)?, || operation(&current))
            })
        })
    })
}

pub(super) fn save_samples(
    workspace: &Path, pid: &str, updated: &SpeechProject, writes: &[(&PerformanceSample, &[u8])],
) -> Result<(), String> {
    let key = writer_key(workspace, pid)?;
    if !SAMPLE_WRITER.try_with(|locked| *locked == key).is_ok_and(|same| same) {
        return Err("sample publication requires the project writer".into());
    }
    let dir = workspace.join(pid);
    let snapshot = if present(&dir.join(PENDING))? { recovery_plan(&dir)? } else { Recovery::default() };
    save_snapshot(workspace, pid, updated, &snapshot, Media::Add(writes))
}

fn samples(book: &SpeechProject) -> impl Iterator<Item = &PerformanceSample> {
    book.performance.iter().flat_map(|doc| doc.samples.iter().flatten())
}

fn protect_samples(dir: &Path, previous: &[PerformanceSample], updated: &SpeechProject) -> Result<(), String> {
    let current: HashMap<_, _> = samples(updated).map(|s| (&s.id, s)).collect();
    for old in previous {
        let next = current.get(&old.id).copied();
        if next == Some(old) { continue }
        if old.availability == Availability::Deleted {
            return Err("deleted sample cannot be restored".into());
        }
        if next.is_some_and(|s| !old.consent && s.consent) {
            return Err("sample consent cannot be restored".into());
        }
        // Only the deletion transaction can discard a recording owned by this writer.
        if old.storage == Storage::Project && old.availability == Availability::Available {
            let op = operation_id(dir, old)?;
            if present(&dir.join(format!("performance-{op}.wav")))? && next.is_none_or(|s| {
                s.storage != old.storage || s.availability != old.availability || s.rev != old.rev
                    || s.audio != old.audio || s.asset_id != old.asset_id || s.reading != old.reading
                    || s.purpose != old.purpose || s.transcript != old.transcript
            }) {
                return Err("project recording requires a sample transaction".into());
            }
        }
    }
    Ok(())
}

fn check_samples(
    stored: &SpeechProject, updated: &SpeechProject, writes: &[(&PerformanceSample, &[u8])],
) -> Result<(), String> {
    let mut previous: HashMap<_, _> = samples(stored).map(|s| (&s.id, s)).collect();
    let mut incoming = HashMap::new();
    for &(sample, wav) in writes {
        if incoming.insert(&sample.id, (sample, wav)).is_some() {
            return Err("duplicate sample write".into());
        }
    }
    let mut assets = HashSet::new();
    for sample in samples(updated) {
        if let Some(asset) = &sample.asset_id {
            if !assets.insert(asset.to_ascii_lowercase()) {
                return Err("duplicate sample asset".into());
            }
        }
        if let Some(old) = previous.remove(&sample.id) {
            if old != sample { return Err("existing sample changed during import".into()) }
            continue;
        }
        sample.check().map_err(|e| format!("sample: {e:?}"))?;
        if sample.storage == Storage::Parameters && sample.availability == Availability::Detached {
            continue;
        }
        let (declared, wav) = incoming.remove(&sample.id).ok_or("missing sample audio")?;
        if declared != sample || !sample.consent {
            return Err("invalid sample revision, storage or consent".into());
        }
        check_sample_metadata(sample)?;
        if let Some(reading) = &sample.reading {
            let bound = updated.performance.iter().flat_map(|d| d.bindings.iter().flatten())
                .any(|b| b.sample.as_ref().is_some_and(|s| s.id == sample.id)
                    && b.reading.as_ref().is_some_and(|r| r.approved && r.selected == *reading
                        && stored.blocks().any(|line| line.id == b.block_id && r.original.id == line.id
                            && r.original.digest == crate::performance::types::digest(&line.text))));
            if !bound { return Err("sample is not bound to a project reading".into()) }
        }
        check_wav(sample, wav)?;
    }
    if !incoming.is_empty() || !previous.is_empty() {
        return Err("sample set does not match publication".into());
    }
    Ok(())
}

pub(super) fn check_sample_id(token: &str) -> Result<(), String> {
    if token.is_empty() || token.len() > 128 || token.to_ascii_lowercase().starts_with("session")
        || !token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("invalid local sample identifier".into());
    }
    Ok(())
}

pub(super) fn check_sample_metadata(sample: &PerformanceSample) -> Result<(), String> {
    if sample.rev != 1 || sample.storage != Storage::Project
        || sample.availability != Availability::Available
        || sample.transcript.as_ref().is_some_and(|t| !t.confirmed)
        || sample.segments.iter().any(|s| !s.confirmed)
    {
        return Err("invalid sample revision, storage or consent".into());
    }
    check_sample_id(&sample.id)?;
    check_sample_id(sample.asset_id.as_deref().ok_or("missing asset")?)
}

pub(super) fn check_wav(sample: &PerformanceSample, wav: &[u8]) -> Result<(), String> {
    verify_sample_pcm(sample, std::io::Cursor::new(wav), || Ok(()), false).map(|_| ())
}

pub(super) fn verify_sample_pcm(
    sample: &PerformanceSample, source: impl std::io::Read,
    check: impl Fn() -> Result<(), String>, retain: bool,
) -> Result<Vec<i16>, String> {
    use sha2::{Digest, Sha256};
    let mut reader = hound::WavReader::new(source).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let audio = &sample.audio;
    if audio.format != "pcm_s16le_mono" || spec.sample_format != hound::SampleFormat::Int
        || spec.bits_per_sample != 16 || spec.channels != 1 || spec.sample_rate != audio.sample_rate
        || audio.from >= audio.to || audio.to > reader.duration()
    {
        return Err("sample format or range mismatch".into());
    }
    let mut pcm = Sha256::new();
    pcm.update(b"pcm_s16le_mono\0");
    pcm.update(spec.sample_rate.to_le_bytes());
    // Only buffer the requested frames, but authenticate every decoded frame before release.
    let mut selected = Vec::new();
    let range = audio.from as usize..audio.to as usize;
    for (index, value) in reader.samples::<i16>().enumerate() {
        if index % 8192 == 0 { check()?; }
        let value = value.map_err(|e| e.to_string())?;
        pcm.update(value.to_le_bytes());
        if retain && range.contains(&index) {
            selected.push(value);
        }
    }
    if crate::voices::checked_zip::digest_hex(pcm) != audio.hash {
        return Err("decoded sample hash mismatch".into());
    }
    check()?;
    Ok(selected)
}


pub(super) enum Media<'a> {
    None,
    Unlink(&'a str, u32),
    Add(&'a [(&'a PerformanceSample, &'a [u8])]),
    Delete(&'a PerformanceSample),
}

pub(super) fn operation_id(dir: &Path, sample: &PerformanceSample) -> Result<String, String> {
    let pid = dir.file_name().and_then(|name| name.to_str()).ok_or("missing project id")?;
    let identity = serde_json::to_vec(&(pid, &sample.id, sample.rev, &sample.audio))
        .map_err(|e| e.to_string())?;
    Ok(sha256(&identity))
}

// Local evidence binds foreign recipes to the exact takes that crossed the
// import boundary. It is never read from, or copied into, an archive.
fn history_digest(pid: &str, project: &SpeechProject) -> Result<Option<String>, String> {
    let Some(doc) = &project.performance else { return Ok(None) };
    let mut history = std::collections::BTreeMap::new();
    for plan in doc.plans.iter().flatten().filter(|p| p.snapshot.project_id != pid) {
        history.insert(&plan.id, (plan, std::collections::BTreeSet::new()));
    }
    if history.is_empty() { return Ok(None); }
    for entry in doc.takes.iter().flatten() {
        if let Some((_, takes)) = history.get_mut(&entry.plan_id) {
            takes.insert((&entry.block_id, entry.take, &entry.recipe_hash));
        }
    }
    if history.values().any(|(_, takes)| takes.is_empty()) {
        return Err("performance: plan belongs to a different project".into());
    }
    let bytes = serde_json::to_vec(&(pid, history)).map_err(|e| e.to_string())?;
    Ok(Some(sha256(&bytes)))
}

fn validate_plan_origin(dir: &Path, project: &SpeechProject) -> Result<(), String> {
    let pid = dir.file_name().and_then(|s| s.to_str()).ok_or("missing project id")?;
    if let Some(expected) = history_digest(pid, project)? {
        if read_optional(&dir.join("performance-history.sha256"))?.as_deref() != Some(expected.as_bytes()) {
            return Err("performance: plan belongs to a different project".into());
        }
    }
    Ok(())
}

pub(super) fn stage_history(
    dir: &Path, pid: &str, project: &SpeechProject, writes: &[(&PerformanceSample, &[u8])],
) -> Result<(), String> {
    if project.performance.iter().flat_map(|d| d.plans.iter().flatten())
        .any(|plan| plan.snapshot.project_id == pid)
    {
        return Err("imported plan claims destination project".into());
    }
    if let Some(hash) = history_digest(pid, project)? {
        publish_new(&dir.join("performance-history.sha256"), hash.as_bytes())?;
    }
    publish_media(dir, project, Media::Add(writes), || Ok(()))
}

fn publish_media(
    dir: &Path, project: &SpeechProject, media: Media<'_>, publish: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let mut created = Vec::new();
    let mut create = |file: PathBuf, bytes: &[u8]| -> Result<(), String> {
        publish_new(&file, bytes)?;
        created.push(file);
        Ok(())
    };
    let result = (|| {
        match media {
            Media::None | Media::Unlink(..) => {}
            Media::Add(writes) => {
                for &(sample, wav) in writes {
                    let op = operation_id(dir, sample)?;
                    create(dir.join(format!("performance-{op}.wav")), wav)?;
                }
            }
            Media::Delete(sample) => {
                let op = operation_id(dir, sample)?;
                let receipt = dir.join(format!(".remove-{op}"));
                match read_optional(&receipt)? {
                    Some(bytes) if bytes != op.as_bytes() => return Err("invalid cleanup receipt".into()),
                    Some(_) => {}
                    None => create(receipt, op.as_bytes())?,
                }
            }
        }
        publish()
    })();
    if let Err(error) = result {
        let mut failures = vec![error];
        for file in created {
            if let Err(cause) = remove_file(&file) { failures.push(cause); }
        }
        return Err(failures.join("; "));
    }
    retry_cleanup(dir, project);
    Ok(())
}

fn retry_cleanup(dir: &Path, project: &SpeechProject) {
    for sample in samples(project).filter(|s| s.availability == Availability::Deleted) {
        let cleanup = || -> Result<(), String> {
            let op = operation_id(dir, sample)?;
            let receipt = dir.join(format!(".remove-{op}"));
            let Some(bytes) = read_optional(&receipt)? else { return Ok(()) };
            if bytes != op.as_bytes() { return Err("invalid cleanup receipt".into()) }
            let name = format!("performance-{op}.wav");
            let asset = dir.join(&name);
            if let Some(wav) = read_optional(&asset)? {
                if project.blocks().flat_map(|b| &b.takes).any(|t| t.file.eq_ignore_ascii_case(&name)) {
                    return Err("sample path belongs to a take".into());
                }
                check_wav(sample, &wav)?;
                remove_file(&asset)?;
            }
            remove_file(&receipt)
        };
        if let Err(error) = cleanup() {
            eprintln!("sample cleanup pending: {error}");
        }
    }
}

pub(super) fn delete_sample(
    workspace: &Path, pid: &str, id: &str, expected_revision: u64,
) -> Result<(), String> {
    delete_sample_guarded(workspace, pid, id, expected_revision, |publish| publish())
}

pub(super) fn delete_sample_guarded(
    workspace: &Path, pid: &str, id: &str, expected_revision: u64,
    commit: impl FnOnce(&mut dyn FnMut() -> Result<(), String>) -> Result<(), String>,
) -> Result<(), String> {
    with_write_snapshot(workspace, pid, |snapshot| {
        let dir = workspace.join(pid);
        crate::app::project_revision_at(&dir)?;
        let stored = load_snapshot(workspace, pid, snapshot)?;
        let sample = samples(&stored).find(|s| s.id == id).ok_or("missing sample")?;
        if sample.availability == Availability::Deleted {
            retry_cleanup(&dir, &stored);
            return Ok(());
        }
        if sample.storage != Storage::Project || sample.availability != Availability::Available {
            return Err("not a project recording".into());
        }
        let mut updated = stored.clone();
        let doc = updated.performance.as_mut().ok_or("missing performance")?;
        let target = doc.samples.iter_mut().flatten().find(|s| s.id == id).ok_or("missing sample")?;
        target.availability = Availability::Deleted;
        target.asset_id = None;
        target.transcript = None;
        target.consent = false;
        super::acting::check_transition(&stored, &updated, false, &HashSet::new())?;
        // Only the storage deletion may retire a recorded assessment after the history check.
        let doc = updated.performance.as_mut().expect("checked performance");
        let affected: HashSet<_> = doc.plans.iter().flatten().filter(|plan| {
            plan.sample.as_ref().is_some_and(|s| s.id == id)
                || plan.snapshot.transition.style_source.as_deref() == Some(id)
                || plan.conversion.as_ref().is_some_and(|c| c.sample_id == id)
        }).map(|p| &p.id).collect();
        for take in doc.takes.iter_mut().flatten().filter(|t| affected.contains(&t.plan_id)) {
            take.qc = crate::performance::types::Qc::Unavailable;
            take.reproducible = false;
        }
        commit(&mut || crate::app::RequestContext::with_exact_revision(expected_revision, || {
            save_snapshot(workspace, pid, &updated, snapshot, Media::Delete(sample))
        }))
    })
}


pub(super) fn save_snapshot(
    workspace: &Path, pid: &str, project: &SpeechProject, snapshot: &Recovery, media: Media<'_>,
) -> Result<(), String> {
    save_document(workspace, pid, project, snapshot, media, None)
}

pub(super) fn save_receipt(
    workspace: &Path, pid: &str, project: &SpeechProject, snapshot: &Recovery, receipt: Receipt,
) -> Result<(), String> {
    save_document(workspace, pid, project, snapshot, Media::None, Some(receipt))
}

fn save_document(
    workspace: &Path, pid: &str, project: &SpeechProject, snapshot: &Recovery, media: Media<'_>, change: Option<Receipt>,
) -> Result<(), String> {
    // Unlike try_edit, direct saves can arrive with a stale in-memory copy.
    if workspace.join(format!(".live-retired-{pid}")).try_exists().map_err(|e| e.to_string())?
        && !present(&workspace.join(pid).join(PROJECT_FILE))?
    {
        return Err(format!("{}: Live session retired", crate::app::PROJECT_CHANGED));
    }
    let document = path(workspace, pid);
    let exists = match snapshot.get(&document) {
        Some(previous) => previous.is_some(),
        None => present(&document)?,
    };
    let mut history_check = Ok(());
    let (recordings, selections, suspended, legacy, notes, mut receipts) = if exists {
        crate::app::project_revision_at(&workspace.join(pid))?;
        let stored = load_snapshot(workspace, pid, snapshot)?;
        if !matches!(media, Media::Delete(_)) {
            history_check = super::acting::check_transition(&stored, project, false, &HashSet::new());
            if let Some(previous) = stored.performance.as_ref().and_then(|d| d.samples.as_ref()) {
                protect_samples(&workspace.join(pid), previous, project)?;
            }
        }
        if let Media::Add(writes) = &media {
            check_samples(&stored, project, writes)?;
        }
        // Recognition publishes its verdict through a locked edit. A whole
        // snapshot can neither confirm an import nor undo a later verdict.
        let imports: HashMap<_, _> = stored.blocks().flat_map(|block| {
            block.takes.iter().filter(|take| take.source == "own")
                .map(move |take| ((block.id.as_str(), take.n), take))
        }).collect();
        for block in project.blocks() {
            for take in &block.takes {
                let Some(&old) = imports.get(&(block.id.as_str(), take.n)) else { continue };
                if !old.file.eq_ignore_ascii_case(&take.file) { continue; }
                let cleared_by_trim = old.cut != take.cut && take.qc.is_none();
                if old.pending_recording != take.pending_recording || (old.qc != take.qc && !cleared_by_trim) {
                    return Err(format!("block {} take {}: recording verdict changed outside verification", block.id, take.n));
                }
            }
        }
        (recordings_before_edit(&stored), stored.selection_inputs(), retained_languages(&stored, project),
            stored.performance.as_ref().is_none_or(Performance::is_empty), stored.ipa_annotations, stored.pinyin_receipts)
    } else {
        if !matches!(media, Media::None) {
            return Err("missing sample project".into());
        }
        (HashMap::new(), None, Vec::new(), false, None, Vec::new())
    };
    if let Some(receipt) = change {
        receipt.verify(workspace, pid, project)?;
        receipts.retain(|old| old.bid != receipt.bid || old.take != receipt.take);
        receipts.push(receipt);
    }
    project.validate_provisional_transitions(selections.as_ref())?;
    save_locked(workspace, pid, project, &recordings, snapshot, WriteOrigin::Snapshot, suspended, legacy, media, history_check, notes, receipts)
        .map(|_| ())
}

fn save_locked(
    workspace: &Path, pid: &str, project: &SpeechProject,
    previous: &Recordings, snapshot: &Recovery, origin: WriteOrigin,
    suspended: Vec<BlockBinding>, legacy: bool, media: Media<'_>,
    history_check: Result<(), String>,
    mut notes: Option<ipa_annotations::Notes>,
    mut receipts: Vec<Receipt>,
) -> Result<SpeechProject, String> {
    validate_plan_origin(&workspace.join(pid), project)?;
    for sample in samples(project) {
        if sample.storage == Storage::Session
            || (sample.storage == Storage::Parameters && sample.availability == Availability::Available)
        {
            return Err("session audio cannot be saved in a project".into());
        }
    }
    let mut thin = project.clone();
    if project.ipa_annotations.is_some() && project.ipa_annotations != notes {
        return Err("ipa_annotations is read-only".into());
    }
    if let Some(entries) = &mut notes {
        entries.reconcile(project);
    }
    thin.ipa_annotations = notes;
    for block in thin.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
        if block.params.is_none() {
            block.seed_override = None;
        }
    }
    thin.suspended_language_blocks.clear();
    let internal = origin == WriteOrigin::Internal;
    check_recordings(&mut thin, previous, origin)?;
    super::project::freeze_selected_sources(&mut thin);
    // Report the broken binding or recording before the broader identity conflict.
    // Both checks still precede every write, including media publication.
    let transition = thin.transition_error.take();
    super::validation::validate_book(&thin)?;
    let dir = workspace.join(pid);
    validate_snapshot(&dir, &thin)?;
    if let Some(error) = transition {
        return Err(error);
    }
    history_check?;
    if let Media::Unlink(block, number) = media {
        // Retire only the selected recording after validating the immutable V1 history.
        let entry = thin.performance.iter_mut().flat_map(|doc| doc.takes.iter_mut().flatten())
            .find(|entry| entry.block_id == block && entry.take == number).ok_or("missing recording")?;
        entry.unlink();
    }
    if !suspended.is_empty() {
        // A global dictionary conflict affects the active view, not the
        // author's stored segment choices. Never replace a new reading or plan.
        let roles: HashMap<_, _> = thin.performance.iter().flat_map(|d| d.characters.iter().flatten())
            .filter_map(|r| Some((&r.speaker, r.speech_lang.as_deref()?))).collect();
        let lines: HashMap<_, _> = thin.blocks().map(|b| (&b.id, b)).collect();
        let mut original = HashMap::new();
        for old in suspended {
            let Some(line) = lines.get(&old.block_id) else { continue };
            let Some(language) = old.language_plan else { continue };
            let role = roles.get(&line.speaker).copied();
            if language.check_block_language(&thin.settings.lang, role, &line.lang).is_ok() {
                original.insert(old.block_id, (old.reading, language));
            }
        }
        for binding in thin.performance.iter_mut().flat_map(|d| d.bindings.iter_mut().flatten()) {
            if let Some((reading, language)) = original.remove(&binding.block_id) {
                if binding.language_plan.is_none() && binding.reading == reading {
                    binding.language_plan = Some(language);
                }
            }
        }
        thin.attached_root = dir.parent().and_then(Path::parent).map(Path::to_path_buf);
        thin.clone().refresh_loaded_plans()?;
    }
    // в проект.json словарь не пишется: он уже в отдельном файле, а пустой массив оставляет поле для старых версий
    let dictionary = std::mem::take(&mut thin.dictionary);
    receipts.retain(|entry| entry.matches(pid, &thin));
    thin.pinyin_receipts = receipts;
    #[derive(serde::Serialize)]
    struct Stored<'a> {
        #[serde(flatten)]
        book: &'a SpeechProject,
        #[serde(skip_serializing_if = "Option::is_none")]
        ipa_annotations: Option<&'a ipa_annotations::Notes>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        pinyin_receipts: &'a Vec<Receipt>,
    }
    let text = serde_json::to_string_pretty(&Stored { book: &thin, ipa_annotations: thin.ipa_annotations.as_ref(),
        pinyin_receipts: &thin.pinyin_receipts })
        .map_err(|e| e.to_string())?;
    let tracking = super::say::archive::retention::before_save(&dir);
    crate::app::save_with_revision(&dir, || {
        if legacy && thin.performance.as_ref().is_some_and(|doc| !doc.is_empty()) {
            backup_legacy(&dir, snapshot)?;
        }
        // Neither a rejected document nor a revision conflict may publish recovery.
        if snapshot.pending {
            apply_recovery(&dir, snapshot)?;
        }
        publish_media(&dir, &thin, media, || {
            let project_tmp = dir.join("project.json.tmp");
            let document = dir.join(PROJECT_FILE);
            let publish_project = || fs::rename(&project_tmp, &document).map_err(|e| format!("{}: {e}", document.display()));
            write_atomic(&project_tmp, text.as_bytes())?;
            let Some(pending) = stage_dictionary(&dir, &project.dictionary, text.as_bytes())? else {
                return publish_project();
            };
            pending.record(&dir)?;
            let dictionary = dictionary_file(&dir);
            let published = fs::rename(dictionary.with_extension("json.tmp"), &dictionary)
                .map_err(|e| format!("{}: {e}", dictionary.display()))
                .and_then(|()| {
                    // A dictionary-only change is already committed by its rename.
                    if pending.old_project == Some(pending.new_project) { Ok(()) } else { publish_project() }
                });
            if let Err(error) = published {
                return match recover(&dir) {
                    Ok(()) => Err(error),
                    Err(cause) => Err(format!("{error}; snapshot recovery failed: {cause}")),
                };
            }
            // Returning Err after commit would roll back the reserved revision, not the files.
            if let Err(error) = finish(&dir) {
                eprintln!("{}: committed snapshot cleanup failed: {error}", dir.display());
            }
            Ok(())
        })
    })?;
    if let Some(tracking) = tracking {
        tracking.saved(&dir, &thin, text.as_bytes(), internal && dictionary.is_empty());
    }
    thin.dictionary = dictionary;
    Ok(thin)
}

pub fn edit<R>(workspace: &Path, pid: &str, change: impl FnOnce(&mut SpeechProject) -> R) -> Result<R, String> {
    try_edit(workspace, pid, |project| Ok(change(project)))
}

pub(super) fn performance_digest(project: &SpeechProject) -> Result<Digest, String> {
    let section = project.performance.as_ref().filter(|doc| !doc.is_empty());
    let bytes = serde_json::to_vec(&(section, &project.reading_revisions))
        .map_err(|error| error.to_string())?;
    Ok(digest(&bytes))
}

// Recognition commits or removes a provisional recording in a separate edit.
// Separate deltas allow recognition jobs to finish in either order.
#[derive(Clone, Eq, PartialEq, Hash)]
enum Candidate {
    Import(String),
    Fragment { file: String, key: String, source: u32 },
}
type RecordingId = (String, u32, Candidate);
#[derive(Clone, Default)]
struct RecordingUndos {
    pending: HashMap<RecordingId, Arc<RecordingUndo>>,
    deferred: Vec<DeferredPlans>,
}

#[derive(Clone)]
struct DeferredPlans {
    source: Arc<RecordingUndo>,
    plans: HashSet<String>,
    waiting: HashSet<RecordingId>,
}

struct RecordingUndo {
    text: String,
    reference: Option<super::project::OwnRef>,
    voice: Option<String>,
    engine: String,
    displaced: Performance,
    dependency_inputs: HashMap<(String, Option<u32>), Digest>,
    sample_inputs: HashMap<String, Digest>,
    pending_binding: Option<BlockBinding>,
    revisions: std::collections::BTreeMap<String, String>,
}

impl RecordingUndo {
    fn dependencies(plan: &crate::performance::types::PerformancePlan)
        -> impl Iterator<Item = (&String, Option<u32>)>
    {
        std::iter::once((&plan.snapshot.block_id, None)).chain(
            plan.snapshot.transition.previous.iter().map(|prev| (&prev.block, Some(prev.take)))
        )
    }

    fn recipe_inputs(book: &SpeechProject, id: &str, recorded: Option<u32>) -> Result<Option<Digest>, String> {
        let Some(line) = book.blocks().find(|b| b.id == id) else { return Ok(None) };
        // A predecessor supplies the recorded audio, not its editable binding
        // or the draft selected by another recognition job. Final validation
        // separately checks that this take is still the effective predecessor.
        if let Some(number) = recorded {
            let Some(take) = line.takes.iter().find(|t| t.n == number) else { return Ok(None) };
            let bytes = serde_json::to_vec(&(
                &line.speaker, &line.lang, book.voice_of(line), book.engine_of(line),
                &take.file, &take.source, take.cut, take.created, take.bytes, take.duration,
            )).map_err(|e| e.to_string())?;
            return Ok(Some(digest(&bytes)));
        }
        let binding = book.performance.iter().flat_map(|d| d.bindings.iter().flatten())
            .find(|b| b.block_id == id).cloned().map(|mut binding| {
                binding.intensity = None;
                binding
            });
        let selected = line.takes.iter().find(|t| Some(t.n) == line.active)
            .map(|t| (t.n, &t.file, t.cut, t.created, t.bytes, t.duration));
        let bytes = serde_json::to_vec(&(
            &line.text, &line.speaker, line.direction.trim(), &line.lang, book.params_of(line),
            &line.own_ref, book.voice_of(line), book.engine_of(line), binding, selected,
        )).map_err(|e| e.to_string())?;
        Ok(Some(digest(&bytes)))
    }

    fn capture(before: &SpeechProject, after: &SpeechProject, block: &str) -> Result<Option<Self>, String> {
        let Some(line) = before.blocks().find(|b| b.id == block) else { return Ok(None) };
        let Some(mut displaced) = before.performance.clone() else { return Ok(None) };
        let current = after.performance.as_ref();
        let pending_binding = current.and_then(|d| d.bindings.as_ref())
            .and_then(|bindings| bindings.iter().find(|b| b.block_id == block)).cloned();
        displaced.characters = None;
        displaced.scenes = None;
        displaced.styles = None;
        displaced.takes = None;
        if let Some(bindings) = &mut displaced.bindings {
            bindings.retain(|b| b.block_id == block && pending_binding.as_ref() != Some(b));
        }
        // Speaking a previously silent line can displace a later continuation
        // even when the imported line never had a binding of its own.
        let mut dependency_inputs = HashMap::new();
        if let Some(plans) = &mut displaced.plans {
            let surviving: std::collections::HashSet<_> = current.into_iter()
                .flat_map(|d| d.plans.iter().flatten()).map(|p| &p.id).collect();
            plans.retain(|p| !surviving.contains(&p.id));
            for (id, recorded) in plans.iter().flat_map(Self::dependencies) {
                let key = (id.clone(), recorded);
                if let std::collections::hash_map::Entry::Vacant(entry) = dependency_inputs.entry(key) {
                    if let Some(inputs) = Self::recipe_inputs(before, id, recorded)? {
                        entry.insert(inputs);
                    }
                }
            }
        }
        let key = |r: &TextRevision| format!("{}@{}", r.id, r.rev);
        let mut keys: std::collections::HashSet<_> = displaced.bindings.iter().flatten()
            .filter_map(|b| b.reading.as_ref())
            .chain(displaced.plans.iter().flatten().map(|p| &p.snapshot.reading))
            .flat_map(|r| [key(&r.original), key(&r.selected)]).collect();
        // Historical takes can keep a sample alive after its binding or recipe is displaced.
        let dependencies: std::collections::HashSet<_> = displaced.plans.iter().flatten()
            .flat_map(|p| [p.sample.as_ref().map(|s| &s.id), p.snapshot.transition.style_source.as_ref()])
            .flatten()
            .chain(displaced.bindings.iter().flatten().filter_map(|b| b.sample.as_ref().map(|s| &s.id)))
            .collect();
        let mut sample_inputs = HashMap::new();
        if let Some(samples) = &mut displaced.samples {
            for sample in samples.iter().filter(|s| dependencies.contains(&s.id)) {
                let bytes = serde_json::to_vec(sample).map_err(|e| e.to_string())?;
                sample_inputs.insert(sample.id.clone(), digest(&bytes));
            }
            samples.retain(|s| s.reading.as_ref().is_some_and(|r| {
                (r.id == block || keys.contains(&key(r))) && !current.into_iter()
                    .flat_map(|d| d.samples.iter().flatten()).any(|t| t.id == s.id)
            }));
            keys.extend(samples.iter().filter_map(|s| s.reading.as_ref().map(key)));
        }
        if displaced.is_empty() { return Ok(None); }
        let revisions = before.reading_revisions.iter().filter(|(id, _)| keys.contains(*id))
            .map(|(id, text)| (id.clone(), text.clone())).collect();
        Ok(Some(Self {
            text: line.text.clone(), reference: line.own_ref.clone(),
            voice: before.voice_of(line), engine: before.engine_of(line).to_owned(),
            displaced, dependency_inputs, sample_inputs, pending_binding, revisions,
        }))
    }

    fn matching_samples(&self, samples: &[crate::performance::types::PerformanceSample]) -> HashSet<String> {
        // References carry only an ID and purpose, not a revision.
        samples.iter().filter(|s| self.sample_inputs.get(&s.id).is_some_and(|expected| {
            serde_json::to_vec(s).is_ok_and(|bytes| digest(&bytes) == *expected)
        })).map(|s| s.id.clone()).collect()
    }

    fn restore(self: &Arc<Self>, project: &mut SpeechProject, id: &RecordingId,
        deferred: &mut Vec<DeferredPlans>, remaining: &HashSet<RecordingId>,
        suspended: &mut Vec<BlockBinding>) {
        let Some(line) = project.blocks().find(|b| b.id == id.0) else { return };
        if line.text != self.text { return; }
        let retained = line.takes.iter().find(|t| t.n == id.1);
        match &id.2 {
            Candidate::Import(_) if retained.is_some() => return,
            // A checked but lower-ranked fragment remains available for comparison.
            Candidate::Fragment { file, key, source } if line.active != Some(*source)
                || retained.is_some_and(|t| t.source != "fragment" || &t.file != file || &t.key != key) => return,
            _ => {}
        }
        let same_recipe_inputs = line.own_ref == self.reference
            && project.voice_of(line) == self.voice && project.engine_of(line) == self.engine;
        let speaker = line.speaker.clone();
        let block_lang = line.lang.clone();
        if project.performance.is_none() {
            if !same_recipe_inputs || self.pending_binding.is_some() || !project.reading_revisions.is_empty() {
                return;
            }
            let mut empty = self.displaced.clone();
            empty.plans = None;
            empty.samples = None;
            project.performance = Some(empty);
        }
        let Some(doc) = project.performance.as_mut() else { return };
        let role_lang = doc.characters.iter().flatten().find(|role| role.speaker == speaker)
            .and_then(|role| role.speech_lang.as_deref());
        let language_matches = |language: &crate::performance::types::LanguagePlan| {
            language.check_block_language(&project.settings.lang, role_lang, &block_lang).is_ok()
        };
        let restore_binding = if let Some(old) = self.displaced.bindings.iter().flatten().next() {
            let Some(binding) = doc.bindings.iter_mut().flatten().find(|b| b.block_id == id.0) else { return };
            let Some(pending) = &self.pending_binding else { return };
            if binding.reading != pending.reading { return; }
            Some((binding, old, pending))
        } else {
            None
        };
        for sample in self.displaced.samples.iter().flatten() {
            let samples = doc.samples.get_or_insert_with(Vec::new);
            if !samples.iter().any(|s| s.id == sample.id) {
                samples.push(sample.clone());
            }
        }
        let matching = self.matching_samples(doc.samples.as_deref().unwrap_or_default());
        let mut restored_language = false;
        if let Some((binding, old, pending)) = restore_binding {
            binding.reading.clone_from(&old.reading);
            if binding.focus == pending.focus { binding.focus.clone_from(&old.focus); }
            if binding.pauses == pending.pauses { binding.pauses.clone_from(&old.pauses); }
            if binding.sample == pending.sample
                && old.sample.as_ref().is_none_or(|s| matching.contains(&s.id))
            {
                binding.sample.clone_from(&old.sample);
            }
            if binding.language_plan == pending.language_plan && old.language_plan.as_ref().is_none_or(language_matches) {
                restored_language = binding.language_plan.is_none() && old.language_plan.is_some();
                binding.language_plan.clone_from(&old.language_plan);
            }
        }
        for (key, text) in &self.revisions {
            let matches = |r: &TextRevision| format!("{}@{}", r.id, r.rev) == *key;
            let used = doc.bindings.iter().flatten().filter_map(|b| b.reading.as_ref())
                .chain(doc.plans.iter().flatten().map(|p| &p.snapshot.reading))
                .any(|r| matches(&r.original) || matches(&r.selected))
                || doc.samples.iter().flatten().filter_map(|s| s.reading.as_ref()).any(matches);
            if used {
                project.reading_revisions.entry(key.clone()).or_insert_with(|| text.clone());
            }
        }
        // The dictionary can change while recognition owns the line. Restore
        // the reading independently of now-invalid pronunciation boundaries.
        if restored_language && project.validate_performance().is_err() {
            let mut candidate = project.clone();
            let global_only = candidate.refresh_loaded_plans().is_ok()
                && candidate.suspended_languages.iter().any(|b| b.block_id == id.0);
            if global_only || project.local_language_conflict(&id.0) {
                let binding = project.performance.iter_mut().flat_map(|d| d.bindings.iter_mut().flatten())
                    .find(|b| b.block_id == id.0).expect("restored binding");
                if global_only {
                    suspended.push(binding.clone());
                }
                binding.language_plan = None;
            }
        }
        if same_recipe_inputs && self.displaced.plans.iter().flatten().next().is_some() {
            deferred.push(DeferredPlans {
                source: Arc::clone(self),
                plans: self.displaced.plans.iter().flatten().map(|p| p.id.clone()).collect(),
                waiting: remaining.clone(),
            });
        }
    }

    fn restore_plans(&self, project: &mut SpeechProject, candidates: &mut HashSet<String>) {
        if let Some(doc) = &project.performance {
            let matching = self.matching_samples(doc.samples.as_deref().unwrap_or_default());
            // Only displaced, unrecorded recipes are candidates. Check each against
            // the final book, including predecessor selection and continuation limits.
            let unchanged: std::collections::HashSet<_> = self.dependency_inputs.iter()
                .filter_map(|((block, recorded), expected)| {
                    Self::recipe_inputs(project, block, *recorded).is_ok_and(|actual| actual == Some(*expected))
                        .then_some((block, *recorded))
                }).collect();
            for plan in self.displaced.plans.iter().flatten() {
                if !candidates.contains(&plan.id)
                    || Self::dependencies(plan).any(|dependency| !unchanged.contains(&dependency))
                {
                    continue;
                }
                if plan.sample.as_ref().is_some_and(|s| !matching.contains(&s.id))
                    || plan.snapshot.transition.style_source.as_ref().is_some_and(|id| !matching.contains(id))
                {
                    continue;
                }
                let doc = project.performance.as_mut().unwrap();
                if doc.plans.iter().flatten().any(|p| p.id == plan.id) {
                    candidates.remove(&plan.id);
                    continue;
                }
                let had_plans = doc.plans.is_some();
                doc.plans.get_or_insert_with(Vec::new).push(plan.clone());
                let reading = &plan.snapshot.reading;
                let mut added = Vec::new();
                for revision in [&reading.original, &reading.selected] {
                    let key = format!("{}@{}", revision.id, revision.rev);
                    if !project.reading_revisions.contains_key(&key) {
                        if let Some(text) = self.revisions.get(&key) {
                            project.reading_revisions.insert(key.clone(), text.clone());
                            added.push(key);
                        }
                    }
                }
                if project.validate_performance().is_err() {
                    let doc = project.performance.as_mut().unwrap();
                    doc.plans.as_mut().unwrap().pop();
                    if !had_plans { doc.plans = None; }
                    for key in added {
                        project.reading_revisions.remove(&key);
                    }
                } else {
                    candidates.remove(&plan.id);
                }
            }
        }
        if project.performance.as_ref().is_some_and(Performance::is_empty) {
            project.performance = None;
        }
    }
}

fn pending_recordings(project: &SpeechProject) -> std::collections::HashSet<RecordingId> {
    project.blocks().flat_map(|block| block.takes.iter().filter_map(move |take| {
        if take.file.is_empty() { return None; }
        let candidate = match take.source.as_str() {
            "own" => Candidate::Import(take.pending_recording.clone()?),
            "fragment" if block.active != Some(take.n) && take.text == block.text => {
                Candidate::Fragment { file: take.file.clone(), key: take.key.clone(), source: block.active? }
            }
            _ => return None,
        };
        Some((block.id.clone(), take.n, candidate))
    })).collect()
}

pub(crate) fn try_edit<R>(
    workspace: &Path,
    pid: &str,
    change: impl FnOnce(&mut SpeechProject) -> Result<R, String>,
) -> Result<R, String> {
    edit_snapshot(workspace, pid, change).map(|(result, _)| result)
}

pub(super) fn edit_snapshot<R>(
    workspace: &Path,
    pid: &str,
    change: impl FnOnce(&mut SpeechProject) -> Result<R, String>,
) -> Result<(R, SpeechProject), String> {
    edit_document(workspace, pid, None, change)
}

pub(super) fn edit_ipa(
    workspace: &Path, pid: &str, revision: u64, change: ipa_annotations::Change,
) -> Result<String, String> {
    crate::app::RequestContext::with_exact_revision(revision, || {
        edit_document(workspace, pid, Some(revision), |book| change.apply(pid, book)).map(|(id, _)| id)
    })
}

fn edit_document<R>(
    workspace: &Path, pid: &str, ipa_revision: Option<u64>,
    change: impl FnOnce(&mut SpeechProject) -> Result<R, String>,
) -> Result<(R, SpeechProject), String> {
    with_write_snapshot(workspace, pid, |snapshot| {
        // Keep only fingerprints, never private sample or reading content. A replay
        // is recognized only while the same project still has the committed result.
        type Replay = (PathBuf, (super::project::QueuedPerformance, Digest));
        static QUEUED: LazyLock<Mutex<std::collections::VecDeque<Replay>>> =
            LazyLock::new(Default::default);
        static RECORDING_UNDO: LazyLock<Mutex<HashMap<PathBuf, RecordingUndos>>> =
            LazyLock::new(Default::default);
        type ApprovalUndo = (u32, Digest, Option<[f64; 2]>);
        static APPROVAL_UNDO: LazyLock<Mutex<HashMap<PathBuf, HashMap<String, ApprovalUndo>>>> =
            LazyLock::new(Default::default);
        let revision = crate::app::project_revision_at(&workspace.join(pid))?;
        let mut project = load_snapshot(workspace, pid, snapshot)?;
        let mut suspended = std::mem::take(&mut project.suspended_languages);
        project.suspended_language_blocks.clear();
        let key = writer_key(workspace, pid)?;
        let mut undo = RECORDING_UNDO.lock().unwrap_or_else(|e| e.into_inner())
            .get(&key).cloned().unwrap_or_default();
        let pending = pending_recordings(&project);
        let queued = QUEUED.lock().unwrap_or_else(|e| e.into_inner()).iter()
            .find_map(|(path, entry)| (path == &key).then(|| entry.clone()));
        let selections = project.selection_inputs();
        let original = if project.performance.is_some() || queued.is_some()
            || !undo.pending.is_empty() || !undo.deferred.is_empty() {
            Some(performance_digest(&project)?)
        } else {
            None
        };
        project.queued_performance = queued.filter(|(_, after)| Some(*after) == original).map(|(prior, _)| prior);
        let replay = project.queued_performance.clone();
        let inputs = original.map(|_| super::project::BookInputs::capture(&project));
        let mut recordings = recordings_before_edit(&project);
        let old_samples = project.performance.as_ref().and_then(|doc| doc.samples.clone());
        let legacy = project.performance.as_ref().is_none_or(Performance::is_empty);
        let approvals: HashMap<_, _> = project.blocks()
            .filter(|b| b.review == "approved")
            .map(|b| (b.id.clone(), b.approved_take))
            .collect();
        let mut notes = project.ipa_annotations.clone();
        let receipts = project.pinyin_receipts.clone();
        if ipa_revision.is_some_and(|expected| expected != revision) {
            return Err(format!("{}: stale IPA revision", crate::app::PROJECT_CHANGED));
        }
        let out = change(&mut project)?;
        if ipa_revision.is_some() {
            notes.clone_from(&project.ipa_annotations);
        }
        project.validate_provisional_transitions(selections.as_ref())?;
        let remaining = pending_recordings(&project);
        let unchanged_document = original.is_some() && Some(performance_digest(&project)?) == original;
        let mut implicit_edit = false;
        if let (Some(inputs), Some(prior)) = (inputs.as_ref(), original) {
            // Only an explicit replacement operation can authorize dropping block history.
            if inputs.preserves_ids(&project) && unchanged_document {
                implicit_edit = true;
                project.reconcile_book_edit(inputs, prior);
            }
        }
        project.reconcile_selection(selections);
        if unchanged_document && !pending.is_subset(&remaining) {
            // Restore each binding once. A second provisional line can still
            // obstruct a continuation after its original owner rolls back.
            for id in pending.difference(&remaining) {
                if let Some(old) = undo.pending.get(id) {
                    old.restore(&mut project, id, &mut undo.deferred, &remaining, &mut suspended);
                }
            }
            undo.deferred.retain_mut(|batch| {
                batch.source.restore_plans(&mut project, &mut batch.plans);
                batch.waiting.retain(|id| remaining.contains(id));
                !batch.waiting.is_empty() && !batch.plans.is_empty()
            });
        } else if !unchanged_document && !undo.deferred.is_empty() {
            // An unrelated author edit is not a decision about the missing
            // recipe. Never overwrite a replacement or an explicit removal.
            undo.deferred.retain_mut(|batch| {
                let Some(doc) = project.performance.as_ref().filter(|d| !d.is_empty()) else { return false };
                for plan in doc.plans.iter().flatten() {
                    batch.plans.remove(&plan.id);
                }
                batch.waiting.retain(|id| remaining.contains(id));
                !batch.waiting.is_empty() && !batch.plans.is_empty()
            });
        }
        for block in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
            let Some(&number) = approvals.get(&block.id) else { continue };
            if matches!(block.review.as_str(), "" | "fix") && block.approved_take == number {
                block.approved_take = None;
                block.approved_take_inferred = false;
            } else if block.review == "approved" && number.is_none() && block.active.is_some()
                && block.approved_take.is_none() && !block.approved_take_inferred
            {
                block.review.clear();
            }
        }
        let after = original.map(|_| performance_digest(&project)).transpose()?;
        undo.pending.retain(|id, _| pending.contains(id) && remaining.contains(id));
        if implicit_edit && original != after && !remaining.is_subset(&pending) {
                let prior = load_snapshot(workspace, pid, snapshot)?;
            for id in remaining.difference(&pending) {
                if prior.blocks().any(|b| b.id == id.0 && b.takes.iter().any(|t| t.n == id.1)) {
                    continue;
                }
                if matches!(&id.2, Candidate::Fragment { .. }) && project.editor_update {
                    continue;
                }
                if let Some(delta) = RecordingUndo::capture(&prior, &project, &id.0)? {
                    undo.pending.insert(id.clone(), Arc::new(delta));
                }
            }
        }
        let origin = if project.editor_update { WriteOrigin::Snapshot } else { WriteOrigin::Internal };
        // Undo of a legacy review may carry the inferred flag. Only the exact
        // decision displaced by clearing or replacing approval can return.
        let mut corrections = APPROVAL_UNDO.lock().unwrap_or_else(|e| e.into_inner())
            .get(&key).cloned().unwrap_or_default();
        corrections.retain(|id, _| recordings.contains_key(id));
        for block in project.blocks() {
            let Some(previous) = recordings.get_mut(&block.id) else { continue };
            let displaced = corrections.remove(&block.id);
            let explicit = project.editor_update && block.review == "approved"
                && !block.approved_take_inferred && block.approved_take.is_some();
            if matches!(block.review.as_str(), "" | "fix") || explicit {
                if let Some((&number, old)) = previous.iter().find(|(_, t)| t.approved && t.approval_inferred) {
                    corrections.insert(block.id.clone(), (number, old.audio_identity()?, old.cut));
                } else if let Some((number, identity, cut)) = displaced {
                    if let Some(old) = previous.get(&number) {
                        if old.audio_identity()? == identity {
                            corrections.insert(block.id.clone(), (number, identity, cut));
                        }
                    }
                }
            } else if project.editor_update && block.review == "approved" && block.approved_take_inferred
                && !previous.values().any(|t| t.approved && t.approval_inferred)
            {
                if let Some((number, identity, cut)) = displaced {
                    if let Some(old) = previous.get(&number) {
                        if old.audio_identity()? == identity && block.approved_take == Some(number)
                            && block.takes.iter().any(|take| take.n == number && take.cut == cut)
                        {
                            for take in previous.values_mut() {
                                take.approved = false;
                            }
                            let old = previous.get_mut(&number).expect("verified approval target");
                            old.cut = cut;
                            old.approved = true;
                            old.approval_inferred = true;
                        }
                    }
                }
            }
        }
        let suspended = if project.suspended_language_blocks.is_empty() {
            suspended
        } else {
            retained_languages(&load_snapshot(workspace, pid, snapshot)?, &project)
        };
        if let Some(previous) = old_samples {
            protect_samples(&workspace.join(pid), &previous, &project)?;
        }
        let has_notes = notes.is_some();
        let publish = || save_locked(workspace, pid, &project, &recordings, snapshot, origin, suspended, legacy, Media::None, Ok(()), notes, receipts);
        let mut saved = if project.editor_update && (!legacy || has_notes) {
            crate::app::RequestContext::with_exact_revision(revision, publish)?
        } else {
            publish()?
        };
        // Suspended language choices are persisted but not part of the editor view.
        saved.performance = project.performance.take();
        {
            let mut cache = APPROVAL_UNDO.lock().unwrap_or_else(|e| e.into_inner());
            if corrections.is_empty() {
                cache.remove(&key);
            } else {
                cache.insert(key.clone(), corrections);
            }
        }
        if !pending.is_empty() || !remaining.is_empty() {
            let mut cache = RECORDING_UNDO.lock().unwrap_or_else(|e| e.into_inner());
            if undo.pending.is_empty() && undo.deferred.is_empty() {
                cache.remove(&key);
            } else {
                cache.insert(key.clone(), undo);
            }
        }
        if let (Some(prior), Some(after)) = (original, after) {
            if prior != after {
                let mut cache = QUEUED.lock().unwrap_or_else(|e| e.into_inner());
                cache.retain(|(path, _)| path != &key);
                if let (Some(mut next), Some(inputs)) = (
                    project.queued_performance.filter(|entry| entry.prior == prior), inputs,
                ) {
                    next.record(replay, inputs, after);
                    cache.push_front((key, (next, after)));
                    cache.truncate(32);
                }
            }
        }
        Ok((out, saved))
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::speech::project as sp;

    #[test]
    fn editor_snapshot_returns_the_committed_legacy_approval_and_dictionary() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut book = sp::from_text("Book", "замок", "A");
        book.dictionary.push(entry("one"));
        let block = &mut book.chapters[0].blocks[0];
        block.takes.push(sp::Take { n: 1, file: "one.wav".into(), ..Default::default() });
        block.active = Some(1);
        block.review = "approved".into();
        save(ws, "book", &book).unwrap();
        let rules = dictionary_file(&ws.join("book"));
        let before = fs::read(&rules).unwrap();
        let (_, saved) = edit_snapshot(ws, "book", |project| {
            project.editor_update = true;
            let block = &mut project.chapters[0].blocks[0];
            block.approved_take = None;
            block.approved_take_inferred = false;
            block.note = "note".into();
            Ok(())
        }).unwrap();
        assert_eq!(saved.chapters[0].blocks[0].approved_take, Some(1));
        assert_eq!(serde_json::to_value(saved).unwrap(), serde_json::to_value(load(ws, "book").unwrap()).unwrap());
        assert_eq!(fs::read(rules).unwrap(), before);
        assert_eq!(crate::app::project_revision_at(&ws.join("book")).unwrap(), 2);
    }

    #[test]
    fn incompatible_pending_snapshot_is_not_published_or_cleaned() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let dir = ws.join("book");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(PROJECT_FILE);
        let backup = file.with_extension("json.bak");
        let invalid = br#"{"kind":"speech","performance":{"schema":2}}"#;
        let valid = br#"{"kind":"speech"}"#;
        for published in [false, true] {
            let live: &[u8] = if published { invalid } else { valid };
            fs::write(&file, live).unwrap();
            fs::write(&backup, invalid).unwrap();
            fs::write(dictionary_file(&dir), b"[]").unwrap();
            Pending {
                old_project: Some(digest(invalid)), old_dictionary: Some(digest(b"[]")),
                new_project: digest(live),
                new_dictionary: if published { digest(b"[]") } else { digest(b"other") },
            }.record(&dir).unwrap();
            let marker = fs::read(dir.join(PENDING)).unwrap();
            assert!(load(ws, "book").is_err());
            assert_eq!(fs::read(&file).unwrap(), live);
            assert_eq!(fs::read(&backup).unwrap(), invalid.as_slice());
            assert_eq!(fs::read(dir.join(PENDING)).unwrap(), marker);
        }
    }

    #[test]
    fn recovery_rejects_orphan_revisions_on_either_side_without_publication() {
        let orphan: &[u8] = br#"{"kind":"speech","reading_revisions":{"b17@1":"private"}}"#;
        assert_recovery_preserves_participants(orphan, "reading_revisions without performance");
    }

    #[test]
    fn recovery_rejects_incompatible_participants_even_when_not_selected() {
        assert_recovery_preserves_participants(
            br#"{"kind":"speech","performance":{"schema":2}}"#, "invalid performance V1 schema",
        );
        assert_recovery_preserves_participants(
            br#"{"kind":"speech","performance":{"schema":2,"schema":1}}"#, "duplicate performance field",
        );
    }

    pub(in crate::speech) fn assert_recovery_preserves_participants(invalid: &[u8], reason: &str) {
        let legacy: &[u8] = br#"{"kind":"speech"}"#;
        for (old, new) in [(legacy, invalid), (invalid, legacy)] {
            for (staged, dictionary_published) in [(true, false), (true, true), (false, false), (false, true)] {
                let root = tempfile::tempdir().unwrap();
                let dir = root.path().join("book");
                fs::create_dir(&dir).unwrap();
                let file = dir.join(PROJECT_FILE);
                let rules = dictionary_file(&dir);
                let mut files = vec![
                    (file.clone(), if staged { old } else { new }),
                    (file.with_extension("json.bak"), old),
                    (rules.clone(), if dictionary_published { b"[ ]".as_slice() } else { b"[]".as_slice() }),
                    (rules.with_extension("json.bak"), b"[]".as_slice()),
                ];
                if staged {
                    files.push((file.with_extension("json.tmp"), new));
                }
                if !dictionary_published {
                    files.push((rules.with_extension("json.tmp"), b"[ ]".as_slice()));
                }
                for (path, bytes) in &files {
                    fs::write(path, bytes).unwrap();
                }
                Pending {
                    old_project: Some(digest(old)), new_project: digest(new),
                    old_dictionary: Some(digest(b"[]")), new_dictionary: digest(b"[ ]"),
                }.record(&dir).unwrap();
                let marker = fs::read(dir.join(PENDING)).unwrap();
                assert!(load(root.path(), "book").unwrap_err().contains(reason));
                assert!(with_project_lock(root.path(), "book", || Ok(())).is_err());
                for (path, bytes) in files {
                    assert_eq!(fs::read(path).unwrap(), bytes);
                }
                assert_eq!(fs::read(dir.join(PENDING)).unwrap(), marker);
            }
        }
    }

    pub(in crate::speech) fn assert_rejected_writes_preserve_pair(invalid: &SpeechProject, reason: &str) {
        let old: &[u8] = br#"{"kind":"speech","name":"old","performance":{"schema":1}}"#;
        let new: &[u8] = br#"{"kind":"speech","name":"new","performance":{"schema":1}}"#;
        let original: &[u8] = b"[]";
        let updated: &[u8] = b"[ ]";
        for project_first in [false, true] {
            for direct in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let ws = root.path();
                let dir = ws.join("book");
                fs::create_dir(&dir).unwrap();
                let document = dir.join(PROJECT_FILE);
                let rules = dictionary_file(&dir);
                let files = [
                    (document.clone(), if project_first { new } else { old }),
                    (rules.clone(), if project_first { original } else { updated }),
                    (document.with_extension("json.bak"), old),
                    (rules.with_extension("json.bak"), original),
                    if project_first { (rules.with_extension("json.tmp"), updated) }
                    else { (document.with_extension("json.tmp"), new) },
                ];
                for (path, bytes) in &files {
                    fs::write(path, bytes).unwrap();
                }
                Pending {
                    old_project: Some(digest(old)), new_project: digest(new),
                    old_dictionary: Some(digest(original)), new_dictionary: digest(updated),
                }.record(&dir).unwrap();
                let marker = fs::read(dir.join(PENDING)).unwrap();
                let revision = crate::app::project_revision_at(&dir).unwrap();
                let write = |candidate: &SpeechProject| {
                    if direct {
                        save(ws, "book", candidate)
                    } else {
                        edit(ws, "book", |book| {
                            assert_eq!(book.name, "old");
                            book.clone_from(candidate);
                        })
                    }
                };
                assert!(write(invalid).unwrap_err().contains(reason));
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
                assert_eq!(fs::read(dir.join(PENDING)).unwrap(), marker);
                for (path, bytes) in &files {
                    assert_eq!(fs::read(path).unwrap().as_slice(), *bytes);
                }
                let mut accepted: SpeechProject = serde_json::from_slice(old).unwrap();
                accepted.name = "accepted".into();
                write(&accepted).unwrap();
                assert_eq!(load(ws, "book").unwrap().name, "accepted");
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision + 1);
                assert!(!dir.join(PENDING).exists());
                assert!(files[2..].iter().all(|(path, _)| !path.exists()));
            }
        }
    }

    #[test]
    fn interrupted_dictionary_rollback_keeps_both_snapshots_available() {
        check_interrupted_rollback(br#"{"kind":"speech","name":"new"}"#, b"[ ]");
    }

    pub(in crate::speech) fn check_interrupted_rollback(new: &[u8], updated: &[u8]) {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let dir = workspace.join("book");
        fs::create_dir_all(&dir).unwrap();
        let old = br#"{"kind":"speech","name":"old"}"#;
        for original in [None, Some(b"[]".as_slice())] {
            fs::write(dir.join(PROJECT_FILE), old).unwrap();
            fs::write(dir.join("project.json.tmp"), new).unwrap();
            let rules = dictionary_file(&dir);
            fs::write(&rules, updated).unwrap();
            if let Some(bytes) = original {
                fs::write(rules.with_extension("json.bak"), bytes).unwrap();
            }
            Pending {
                old_project: Some(digest(old)), new_project: digest(new),
                old_dictionary: original.map(digest), new_dictionary: digest(updated),
            }.record(&dir).unwrap();
            restore_participants(&dir, &recovery_plan(&dir).unwrap()).unwrap();
            let staged = rules.with_extension("json.tmp");
            assert_eq!(fs::read(&staged).unwrap(), updated);
            fs::write(&staged, b"corrupt").unwrap();
            let participants = || {
                [PROJECT_FILE, DICTIONARY_FILE, "project.json.tmp", "dictionary.json.tmp",
                    "project.json.bak", "dictionary.json.bak", PENDING]
                    .map(|name| read_optional(&dir.join(name)).unwrap())
            };
            let before = participants();
            assert!(load(&workspace, "book").unwrap_err().contains("unrecognized snapshot"));
            assert_eq!(participants(), before);
            fs::write(&staged, updated).unwrap();
            for _ in 0..2 {
                assert_eq!(load(&workspace, "book").unwrap().name, "old");
            }
            if present(&dir.join(PENDING)).unwrap() {
                recover(&dir).unwrap();
            }
            assert_eq!(read_optional(&rules).unwrap().as_deref(), original);
            assert_eq!(fs::read(dir.join(PROJECT_FILE)).unwrap(), old.as_slice());
        }
    }

    #[test]
    fn recovery_preserves_unrecognized_sidecars_before_and_after_publication() {
        let old: &[u8] = br#"{"kind":"speech","name":"old"}"#;
        let new: &[u8] = br#"{"kind":"speech","name":"new"}"#;
        let original: &[u8] = b"[]";
        let updated: &[u8] = b"[ ]";
        for (name, foreign) in [
            (PROJECT_FILE, br#"{"kind":"speech"}"#.as_slice()),
            (PROJECT_FILE, br#"{"kind":"speech","performance":{"schema":1}}"#.as_slice()),
            (PROJECT_FILE, br#"{"kind":"speech","performance":{"schema":1,"bindings":[{"blockId":"b"}]}}"#.as_slice()),
            ("dictionary.json", b"[  ]".as_slice()),
        ] {
            for suffix in ["json.bak", "json.tmp"] {
                for published in [false, true] {
                    let root = tempfile::tempdir().unwrap();
                    let dir = root.path().join("book");
                    fs::create_dir(&dir).unwrap();
                    let document = dir.join(PROJECT_FILE);
                    let rules = dictionary_file(&dir);
                    let mut files = [
                        (document.clone(), if published { new } else { old }),
                        (rules.clone(), if published { updated } else { original }),
                        (document.with_extension("json.bak"), old),
                        (document.with_extension("json.tmp"), new),
                        (rules.with_extension("json.bak"), original),
                        (rules.with_extension("json.tmp"), updated),
                    ];
                    let target = dir.join(name).with_extension(suffix);
                    for (path, bytes) in &mut files {
                        if *path == target { *bytes = foreign; }
                        fs::write(&*path, *bytes).unwrap();
                    }
                    Pending {
                        old_project: Some(digest(old)), new_project: digest(new),
                        old_dictionary: Some(digest(original)), new_dictionary: digest(updated),
                    }.record(&dir).unwrap();
                    let marker = fs::read(dir.join(PENDING)).unwrap();
                    assert!(load(root.path(), "book").unwrap_err().contains("unrecognized snapshot"));
                    assert!(with_project_lock(root.path(), "book", || Ok(())).is_err());
                    for (path, bytes) in files {
                        assert_eq!(fs::read(path).unwrap(), bytes);
                    }
                    assert_eq!(fs::read(dir.join(PENDING)).unwrap(), marker);
                }
            }
        }
    }

    #[test]
    fn recovery_only_replaces_recognized_publication_states() {
        let old: &[u8] = br#"{"kind":"speech","name":"Before","performance":{"schema":1,"bindings":[]}}"#;
        let new: &[u8] = br#"{"kind":"speech","name":"After","performance":{"schema":1,"bindings":[]}}"#;
        let foreign: &[u8] = br#"{"kind":"speech","performance":{"schema":2}}"#;
        let original: &[u8] = b"[]";
        let updated: &[u8] = b"[ ]";
        for (live, rules, expected) in [
            (old, original, Some("Before")),
            (old, updated, Some("Before")),
            (new, original, Some("Before")),
            (new, updated, Some("After")),
            (foreign, updated, None),
            (new, b"[  ]".as_slice(), None),
        ] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("book");
            fs::create_dir(&dir).unwrap();
            let file = dir.join(PROJECT_FILE);
            let dictionary = dictionary_file(&dir);
            let backup = file.with_extension("json.bak");
            let prior_rules = dictionary.with_extension("json.bak");
            fs::write(&file, live).unwrap();
            fs::write(&dictionary, rules).unwrap();
            fs::write(&backup, old).unwrap();
            fs::write(&prior_rules, original).unwrap();
            Pending {
                old_project: Some(digest(old)), old_dictionary: Some(digest(original)),
                new_project: digest(new), new_dictionary: digest(updated),
            }.record(&dir).unwrap();
            let marker = fs::read(dir.join(PENDING)).unwrap();
            let result = load(root.path(), "book");
            assert_eq!(fs::read(&file).unwrap(), live);
            assert_eq!(fs::read(&dictionary).unwrap(), rules);
            assert_eq!(fs::read(&backup).unwrap(), old);
            assert_eq!(fs::read(&prior_rules).unwrap(), original);
            assert_eq!(fs::read(dir.join(PENDING)).unwrap(), marker);
            if let Some(name) = expected {
                assert_eq!(result.unwrap().name, name);
                with_project_lock(root.path(), "book", || Ok(())).unwrap();
                assert_eq!(fs::read(&file).unwrap(), if name == "After" { new } else { old });
                assert_eq!(fs::read(&dictionary).unwrap(), if name == "After" { updated } else { original });
                assert!(!dir.join(PENDING).exists());
                assert!(!backup.exists());
                assert!(!prior_rules.exists());
            } else {
                assert!(result.unwrap_err().contains("unrecognized snapshot"));
                assert!(with_project_lock(root.path(), "book", || Ok(())).is_err());
                assert_eq!(fs::read(&file).unwrap(), live);
                assert_eq!(fs::read(&dictionary).unwrap(), rules);
                assert_eq!(fs::read(&backup).unwrap(), old);
                assert_eq!(fs::read(&prior_rules).unwrap(), original);
                assert_eq!(fs::read(dir.join(PENDING)).unwrap(), marker);
            }
        }
    }

    #[tokio::test]
    async fn interrupted_pair_card() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = &state.workspace;
        let pid = "interrupted";
        let dir = ws.join(pid);
        let mut book = sp::from_lines("Before", &"Замок стоял.\n".repeat(5000), "N");
        book.dictionary.push(entry("rule"));
        let paths = super::super::api::paths(&state);
        let keys = super::super::jobs::keys_checked(&paths, &book).unwrap();
        let block = &mut book.chapters[0].blocks[0];
        block.active = Some(1);
        block.takes.push(sp::Take { n: 1, key: keys[&block.id].clone(), file: "one.wav".into(), ..Default::default() });
        save(ws, pid, &book).unwrap();
        let revision = crate::app::project_revision_at(&dir).unwrap();
        let document = path(ws, pid);
        let dictionary = dictionary_file(&dir);
        let old_project = fs::read(&document).unwrap();
        let old_dictionary = fs::read(&dictionary).unwrap();
        book.name = "After".into();
        let mut entries = std::mem::take(&mut book.dictionary);
        entries[0].say = "зам+ок".into();
        let new_project = serde_json::to_vec_pretty(&book).unwrap();
        let pending = stage_dictionary(&dir, &entries, &new_project).unwrap().unwrap();
        pending.record(&dir).unwrap();
        let new_dictionary = fs::read(dictionary.with_extension("json.tmp")).unwrap();
        fs::rename(dictionary.with_extension("json.tmp"), &dictionary).unwrap();
        let marker = fs::read(dir.join(PENDING)).unwrap();
        for (project_bytes, dictionary_bytes) in [(&old_project, &new_dictionary), (&new_project, &old_dictionary)] {
            fs::write(&document, project_bytes).unwrap();
            fs::write(&dictionary, dictionary_bytes).unwrap();
            let response = measured_list(state.clone(), &[&document, &document.with_extension("json.bak")]).await;
            assert!(response.status().is_success());
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let result: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(result["projects"][0]["name"], "Before", "{result}");
            assert_eq!(result["projects"][0]["ready"], 1);
            assert!(result.get("errors").is_none());
            assert_eq!(fs::read(dir.join(PENDING)).unwrap(), marker);
            assert_eq!(&fs::read(&document).unwrap(), project_bytes);
            assert_eq!(&fs::read(&dictionary).unwrap(), dictionary_bytes);
            assert_eq!(fs::read(document.with_extension("json.bak")).unwrap(), old_project);
            assert_eq!(fs::read(dictionary.with_extension("json.bak")).unwrap(), old_dictionary);
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
        }
    }

    #[tokio::test]
    async fn committed_pending_card() {
        use axum::extract::{Query, State};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = &state.workspace;
        let pid = "confirmed";
        let dir = ws.join(pid);
        let mut book = sp::from_text("Committed", "Замок стоял.", "N");
        book.dictionary.push(entry("rule"));
        let paths = super::super::api::paths(&state);
        let keys = super::super::jobs::keys_checked(&paths, &book).unwrap();
        let block = &mut book.chapters[0].blocks[0];
        block.active = Some(1);
        block.takes.push(sp::Take { n: 1, key: keys[&block.id].clone(), file: "one.wav".into(), ..Default::default() });
        save(ws, pid, &book).unwrap();
        let document = fs::read(path(ws, pid)).unwrap();
        let dictionary = fs::read(dictionary_file(&dir)).unwrap();
        let revision = crate::app::project_revision_at(&dir).unwrap();
        for phase in ["published", "project", "dictionary", "previous"] {
            let old_project = matches!(phase, "previous" | "project");
            let old_dictionary = matches!(phase, "previous" | "dictionary");
            let pending = Pending {
                old_project: Some(if old_project { digest(&document) } else { digest(b"missing old project") }),
                old_dictionary: Some(if old_dictionary { digest(&dictionary) } else { digest(b"missing old dictionary") }),
                new_project: if old_project { digest(b"other") } else { digest(&document) },
                new_dictionary: if old_dictionary { digest(b"other") } else { digest(&dictionary) },
            };
            pending.record(&dir).unwrap();
            let marker = fs::read(dir.join(PENDING)).unwrap();
            let response = crate::speech::http::list(State(state.clone()), Query(vec![])).await;
            assert!(response.status().is_success());
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let result: Value = serde_json::from_slice(&body).unwrap();
            if matches!(phase, "published" | "previous") {
                assert_eq!(result["projects"][0]["pid"], pid);
                assert_eq!(result["projects"][0]["ready"], 1);
                assert!(result["projects"][0].get("dictionary_error").is_none());
                assert!(result.get("errors").is_none());
            } else {
                assert_eq!(result["projects"], serde_json::json!([]));
                assert_eq!(result["errors"][0]["pid"], pid);
                assert!(result["errors"][0]["detail"].as_str().unwrap().contains(PENDING));
            }
            assert_eq!(fs::read(dir.join(PENDING)).unwrap(), marker);
            assert_eq!(fs::read(path(ws, pid)).unwrap(), document);
            assert_eq!(fs::read(dictionary_file(&dir)).unwrap(), dictionary);
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
        }
    }

    #[tokio::test]
    async fn same_time_ready() {
        use std::time::{Duration, UNIX_EPOCH};

        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = &state.workspace;
        let pid = "book1";
        let dir = ws.join(pid);
        let file = path(ws, pid);
        let dictionary = dictionary_file(&dir);
        let mut book = sp::from_text("Book", "cat", "N");
        book.dictionary.push(Entry { id: "one".into(), find: "cat".into(), say: "dog".into(), ..Default::default() });
        let paths = super::super::api::paths(&state);
        let keys = super::super::jobs::keys_checked(&paths, &book).unwrap();
        let block = &mut book.chapters[0].blocks[0];
        block.active = Some(1);
        block.takes.push(sp::Take { n: 1, key: keys[&block.id].clone(), file: "one.wav".into(), ..Default::default() });
        let stamp = UNIX_EPOCH + Duration::from_secs(1700000000);
        let mut lengths = None;
        for (word, say, ready) in [("cat", "dog", 1), ("cot", "dog", 0), ("cat", "dog", 1), ("cat", "hen", 0)] {
            book.chapters[0].blocks[0].text = word.into();
            book.dictionary[0].say = say.into();
            save(ws, pid, &book).unwrap();
            for path in [&file, &dictionary] {
                fs::File::options().write(true).open(path).unwrap().set_modified(stamp).unwrap();
            }
            let revision = crate::app::project_revision_at(&dir).unwrap();
            let bytes = || (fs::read(&file).unwrap(), fs::read(&dictionary).unwrap());
            let before = bytes();
            let sizes = (before.0.len(), before.1.len());
            assert_eq!(*lengths.get_or_insert(sizes), sizes);
            let response = measured_list(state.clone(), &[&file]).await;
            assert!(response.status().is_success());
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let result: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(result["projects"][0]["ready"], ready, "{result}");
            assert_eq!(result["projects"][0]["mtime"], 1700000000);
            assert_eq!(bytes(), before);
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
            assert_eq!(dictionary.metadata().unwrap().modified().unwrap(), stamp);
        }
    }

    fn entry(id: &str) -> Entry {
        Entry { id: id.into(), find: "замок".into(), say: "з+амок".into(), ..Default::default() }
    }

    fn shown(ws: &Path, pid: &str) -> Value {
        serde_json::from_slice(&std::fs::read(path(ws, pid)).unwrap()).unwrap()
    }

    #[test]
    fn the_dictionary_lives_in_its_own_file_and_the_project_stays_small() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut project = sp::from_text("P", "Hello", "Narrator");
        project.dictionary = vec![entry("e1"), entry("e2")];
        save(ws, "p1", &project).unwrap();
        assert_eq!(shown(ws, "p1")["dictionary"], serde_json::json!([]), "в проекте.json словаря нет");
        let side: Vec<Entry> = serde_json::from_slice(&std::fs::read(dictionary_file(&ws.join("p1"))).unwrap()).unwrap();
        assert_eq!(side.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["e1", "e2"]);
        let again = load(ws, "p1").unwrap();
        assert_eq!(again.dictionary.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["e1", "e2"]);
    }

    #[test]
    fn an_empty_dictionary_written_on_purpose_is_not_replaced_by_the_side_file() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut project = sp::from_text("P", "Hello", "Narrator");
        project.dictionary = vec![entry("e1")];
        save(ws, "p2", &project).unwrap();
        project.dictionary.clear();
        save(ws, "p2", &project).unwrap();
        assert!(load(ws, "p2").unwrap().dictionary.is_empty(), "удалённый словарь не воскресает");
    }

    #[test]
    fn a_dictionary_inside_an_old_project_is_read_and_moves_out_on_save() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut project = sp::from_text("P", "Hello", "Narrator");
        project.dictionary = vec![entry("old")];
        std::fs::create_dir_all(ws.join("p3")).unwrap();
        std::fs::write(path(ws, "p3"), serde_json::to_vec_pretty(&project).unwrap()).unwrap();
        assert!(!dictionary_file(&ws.join("p3")).exists());
        let loaded = load(ws, "p3").unwrap();
        assert_eq!(loaded.dictionary.len(), 1, "старый проект читается как раньше");
        save(ws, "p3", &loaded).unwrap();
        assert!(dictionary_file(&ws.join("p3")).exists(), "сохранение выносит словарь в отдельный файл");
        assert_eq!(shown(ws, "p3")["dictionary"], serde_json::json!([]));
        assert_eq!(load(ws, "p3").unwrap().dictionary.len(), 1);
    }

    #[test]
    fn a_dictionary_written_into_the_project_by_an_old_version_wins_over_the_side_file() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut project = sp::from_text("P", "Hello", "Narrator");
        project.dictionary = vec![entry("side")];
        save(ws, "p4", &project).unwrap();
        // старая версия не знает отдельного файла и пишет словарь внутрь проекта.json
        project.dictionary = vec![entry("inline")];
        let mut v = serde_json::to_value(&project).unwrap();
        v["dictionary"] = serde_json::to_value(&project.dictionary).unwrap();
        std::fs::write(path(ws, "p4"), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
        assert_eq!(load(ws, "p4").unwrap().dictionary.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["inline"]);
    }

    #[test]
    fn a_change_to_note_review_or_source_alone_reaches_the_file() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut project = sp::from_text("P", "Hello", "Narrator");
        project.dictionary = vec![entry("e1")];
        save(ws, "p6", &project).unwrap();
        project.dictionary[0].note = "проверено".into();
        project.dictionary[0].review = "approved".into();
        project.dictionary[0].source = "imported.dic".into();
        save(ws, "p6", &project).unwrap();
        let side: Vec<Entry> = serde_json::from_slice(&std::fs::read(dictionary_file(&ws.join("p6"))).unwrap()).unwrap();
        assert_eq!(
            (side[0].note.as_str(), side[0].review.as_str(), side[0].source.as_str()),
            ("проверено", "approved", "imported.dic")
        );
    }

    #[tokio::test]
    async fn a_refused_save_leaves_the_dictionary_file_as_it_was() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = format!("refused{}", crate::platform::ids::new_id());
        let mut project = sp::from_text("P", "Hello", "Narrator");
        project.dictionary = vec![entry("kept")];
        save(ws, &pid, &project).unwrap();
        let file = dictionary_file(&ws.join(&pid));
        let before = std::fs::read(&file).unwrap();
        // окно сохраняет состояние до собственного сохранения студии: ревизия его отклоняет (409)
        let mut changed = project.clone();
        changed.dictionary = vec![entry("lost")];
        let stale = crate::app::RequestContext::new("window:stale".into(), Some(0));
        let refused = stale.run(async { save(ws, &pid, &changed) }).await;
        assert!(refused.unwrap_err().starts_with(crate::app::PROJECT_CHANGED));
        assert_eq!(std::fs::read(&file).unwrap(), before, "отвергнутое сохранение не трогает словарь");
        assert_eq!(load(ws, &pid).unwrap().dictionary.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["kept"]);
    }

    #[test]
    fn a_project_that_cannot_be_written_leaves_the_dictionary_as_it_was() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut project = sp::from_text("P", "Hello", "Narrator");
        project.dictionary = vec![entry("kept")];
        save(ws, "p7", &project).unwrap();
        let file = dictionary_file(&ws.join("p7"));
        let before = std::fs::read(&file).unwrap();
        // проект не пишется: на месте его временного файла стоит папка
        std::fs::create_dir(ws.join("p7").join("project.json.tmp")).unwrap();
        project.dictionary = vec![entry("lost")];
        assert!(save(ws, "p7", &project).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before, "отвергнутое сохранение не меняет правила");
        assert_eq!(load(ws, "p7").unwrap().dictionary.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["kept"]);
    }

    #[test]
    fn a_project_that_cannot_take_its_name_puts_the_dictionary_back() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut project = sp::from_text("P", "Hello", "Narrator");
        project.dictionary = vec![entry("kept")];
        save(ws, "p8", &project).unwrap();
        let file = dictionary_file(&ws.join("p8"));
        let before = std::fs::read(&file).unwrap();
        // имя проекта занято папкой: словарь к этому времени уже сменён, и его надо вернуть
        let project_file = path(ws, "p8");
        std::fs::remove_file(&project_file).unwrap();
        std::fs::create_dir(&project_file).unwrap();
        project.dictionary = vec![entry("lost")];
        assert!(save(ws, "p8", &project).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before, "правки, которые не сохранились, вернулись");
    }
}
