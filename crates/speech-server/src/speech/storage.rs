//! Speech project persistence; keeps the existing writer and revision ordering.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use super::project::{SpeechProject, KIND};
use crate::platform::fs::write_atomic;
use crate::platform::workspace::{is_pid, project_file as path};
use crate::text::pron_dict::Entry;
use serde_json::Value;

/// Словарь проекта лежит отдельным файлом: он бывает в сотню тысяч записей, а проект.json читается на каждый показ,
/// поэтому 40 МБ словаря внутри него превращали открытие проекта в десятки секунд.
const DICTIONARY_FILE: &str = "dictionary.json";
const PROJECT_FILE: &str = "project.json";
const PENDING: &str = "save.pending";

#[cfg(test)]
mod dictionary_lifecycle_tests;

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

fn read_optional(file: &Path) -> Result<Option<Vec<u8>>, String> {
    if !present(file)? {
        return Ok(None);
    }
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

#[derive(Default)]
pub(super) struct Recovery(Vec<(PathBuf, Previous)>);

impl Recovery {
    pub(super) fn get(&self, path: &Path) -> Option<&Previous> {
        self.0.iter().find(|(file, _)| file == path).map(|(_, previous)| previous)
    }
}

fn recovery_plan(dir: &Path) -> Result<Recovery, String> {
    let pending = Pending::read(dir)?;
    let document = dir.join(PROJECT_FILE);
    let dictionary = dictionary_file(dir);
    let project_hash = read_optional(&document)?.as_deref().map(digest);
    let dictionary_hash = read_optional(&dictionary)?.as_deref().map(digest);
    if project_hash == Some(pending.new_project) && dictionary_hash == Some(pending.new_dictionary) {
        return Ok(Recovery::default());
    }

    // Prove the entire old snapshot before changing either half. Keep both backups until
    // recovery itself can be interrupted and repeated with the same result.
    let mut restore = Vec::new();
    for (file, actual, old, new) in [
        (document, project_hash, pending.old_project, pending.new_project),
        (dictionary, dictionary_hash, pending.old_dictionary, pending.new_dictionary),
    ] {
        if actual == old {
            continue;
        }
        let bytes = if let Some(expected) = old {
            let backup = file.with_extension("json.bak");
            let invalid = || format!("{}: missing or invalid snapshot backup", backup.display());
            if !present(&backup)? {
                return Err(invalid());
            }
            let failed = |error: std::io::Error| format!("{}: {error}", backup.display());
            let mut handle = fs::File::open(&backup).map_err(failed)?;
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut handle, &mut data).map_err(failed)?;
            if digest(&data) != expected {
                return Err(invalid());
            }
            Some((data, handle.metadata().map_err(failed)?))
        } else if actual == Some(new) {
            None
        } else {
            return Err(format!("{}: unrecognized snapshot", file.display()));
        };
        restore.push((file, bytes));
    }
    Ok(Recovery(restore))
}

fn recover(dir: &Path) -> Result<(), String> {
    for (file, previous) in recovery_plan(dir)?.0 {
        match previous {
            Some((bytes, _)) => write_atomic(&file, &bytes)?,
            None => remove_file(&file)?,
        }
    }
    finish(dir)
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
    let key = writer_key(workspace, pid)?;
    let lock = WRITERS.lock().unwrap_or_else(|p| p.into_inner()).entry(key).or_default().clone();
    let _turn = lock.lock().unwrap_or_else(|p| p.into_inner());
    let dir = workspace.join(pid);
    if present(&dir.join(PENDING)).map_err(|error| format!("{}: {error}", dir.display()))? {
        crate::app::project_revision_at(&dir)?;
        if allow_recovery {
            recover(&dir)?;
        } else {
            let plan = recovery_plan(&dir).map_err(|error| format!("{}: {error}", dir.join(PENDING).display()))?;
            return operation(&plan);
        }
    }
    operation(&Recovery::default())
}

pub fn load(workspace: &Path, pid: &str) -> Result<SpeechProject, String> {
    with_project_lock(workspace, pid, || load_locked(workspace, pid))
}

fn load_locked(workspace: &Path, pid: &str) -> Result<SpeechProject, String> {
    crate::app::project_revision_at(&workspace.join(pid))?;
    let p = path(workspace, pid);
    let text = std::fs::read_to_string(&p).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            t!("project-missing", pid = pid.to_string())
        } else {
            format!("{}: {e}", p.display())
        }
    })?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    if v.get("kind").and_then(Value::as_str) != Some(KIND) {
        return Err(format!("project {pid} is not a speech project"));
    }
    let mut project: SpeechProject = serde_json::from_value(v).map_err(|e| format!("{}: {e}", p.display()))?;
    attach_dictionary(workspace, pid, &mut project)?;
    Ok(project)
}

/// Дописать словарь проекта из отдельного файла в уже разобранный проект. Непустой словарь внутри проекта.json —
/// запись старой версии, которая ещё не знает отдельного файла: ему и верим, а отдельный файл появится при первом
/// сохранении. Иначе словарь берётся из отдельного файла.
pub fn attach_dictionary(workspace: &Path, pid: &str, project: &mut SpeechProject) -> Result<(), String> {
    if !is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    let dir = workspace.join(pid);
    if present(&dir.join(PENDING))? {
        return Err(format!("{}: incomplete project snapshot", dir.join(PENDING).display()));
    }
    attach_verified_dictionary(&dir, project, &Recovery::default())
}

pub(super) fn attach_verified_dictionary(dir: &Path, project: &mut SpeechProject, snapshot: &Recovery) -> Result<(), String> {
    if project.dictionary.is_empty() {
        if let Some(entries) = read_dictionary(dir, snapshot)? {
            project.dictionary = entries;
        }
    }
    super::project::infer_approvals(project);
    Ok(())
}

/// Записать проект через ревизии (кто сохранил — окно, агент, задача — узнают все окна).
pub fn save(workspace: &Path, pid: &str, project: &SpeechProject) -> Result<(), String> {
    with_project_lock(workspace, pid, || save_locked(workspace, pid, project))
}

fn save_locked(workspace: &Path, pid: &str, project: &SpeechProject) -> Result<(), String> {
    super::validation::validate(project)?;
    let dir = workspace.join(pid);
    // в проект.json словарь не пишется: он уже в отдельном файле, а пустой массив оставляет поле для старых версий
    let mut thin = project.clone();
    thin.dictionary = Vec::new();
    let text = serde_json::to_string_pretty(&thin).map_err(|e| e.to_string())?;
    crate::app::save_with_revision(&dir, || {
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
}

pub fn edit<R>(workspace: &Path, pid: &str, change: impl FnOnce(&mut SpeechProject) -> R) -> Result<R, String> {
    try_edit(workspace, pid, |project| Ok(change(project)))
}

pub(crate) fn try_edit<R>(
    workspace: &Path,
    pid: &str,
    change: impl FnOnce(&mut SpeechProject) -> Result<R, String>,
) -> Result<R, String> {
    with_project_lock(workspace, pid, || {
        let mut project = load_locked(workspace, pid)?;
        let approvals: HashMap<_, _> = project.blocks()
            .filter(|b| b.review == "approved")
            .map(|b| (b.id.clone(), b.approved_take))
            .collect();
        let out = change(&mut project)?;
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
        save_locked(workspace, pid, &project)?;
        Ok(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::project as sp;

    #[tokio::test]
    async fn interrupted_pair_card() {
        use axum::extract::{Query, State};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = &state.workspace;
        let pid = "interrupted";
        let dir = ws.join(pid);
        let mut book = sp::from_text("Before", "Замок стоял.", "N");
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
            let response = crate::speech::http::list(State(state.clone()), Query(vec![])).await;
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
        use axum::extract::{Query, State};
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
            let response = crate::speech::http::list(State(state.clone()), Query(vec![])).await;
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
