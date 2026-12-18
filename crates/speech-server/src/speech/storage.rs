//! Speech project persistence; keeps the existing writer and revision ordering.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use super::project::{SpeechProject, KIND};
use crate::platform::workspace::{is_pid, project_file as path};
use crate::text::pron_dict::Entry;
use serde_json::Value;

/// Словарь проекта лежит отдельным файлом: он бывает в сотню тысяч записей, а проект.json читается на каждый показ,
/// поэтому 40 МБ словаря внутри него превращали открытие проекта в десятки секунд.
const DICTIONARY_FILE: &str = "dictionary.json";

fn dictionary_file(dir: &Path) -> PathBuf {
    dir.join(DICTIONARY_FILE)
}

fn recover_publication(dir: &Path) -> Result<(), String> {
    let pending = dir.join("save.pending");
    if !pending.exists() {
        return Ok(());
    }
    let dictionary = dictionary_file(dir);
    let backup = dictionary.with_extension("json.bak");
    let project_tmp = dir.join("project.json.tmp");
    let dictionary_tmp = dictionary.with_extension("json.tmp");
    let state = std::fs::read_to_string(&pending).map_err(|e| format!("{}: {e}", pending.display()))?;
    let mut fields = state.split_whitespace();
    let changed = fields.next() == Some("dictionary");
    let prior = fields.next();
    let had_old = prior == Some("old");
    if fields.next().is_some() || !changed || !matches!(prior, Some("old" | "new")) {
        return Err(format!("{}: invalid pending project publication", pending.display()));
    }

    if project_tmp.exists() {
        if had_old {
            if !backup.exists() {
                return Err(format!("{}: the prior dictionary backup is missing during recovery", backup.display()));
            }
            let restore = dictionary.with_extension("json.restore");
            std::fs::copy(&backup, &restore).map_err(|e| format!("{}: {e}", restore.display()))?;
            replace_file(&restore, &dictionary).map_err(|e| format!("{}: {e}", dictionary.display()))?;
        } else if dictionary.exists() {
            std::fs::remove_file(&dictionary).map_err(|e| format!("{}: {e}", dictionary.display()))?;
        }
    }
    CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|hit| hit.path != dictionary);
    WRITTEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|hit| hit.file != dictionary);

    for file in [&project_tmp, &dictionary_tmp, &backup] {
        if file.exists() {
            std::fs::remove_file(file).map_err(|e| format!("{}: {e}", file.display()))?;
        }
    }
    std::fs::remove_file(&pending).map_err(|e| format!("{}: {e}", pending.display()))?;
    Ok(())
}

fn write_synced(path: &Path, contents: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(contents).map_err(|e| format!("{}: {e}", path.display()))?;
    file.sync_all().map_err(|e| format!("{}: {e}", path.display()))
}

fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
        let ok = unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), windows_sys::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING | windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH) };
        if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }
    #[cfg(not(windows))]
    { std::fs::rename(from, to) }
}

/// Словарь из отдельного файла; `None` — файла нет. Разобранный словарь помнится по пути, времени правки и размеру:
/// проект на сто тысяч записей иначе разбирает 26 МБ на каждый показ, а показов у окна много.
struct Cached {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    len: u64,
    entries: Vec<Entry>,
}

/// The dictionaries read lately, by path and timestamp: publishing a replacement drops its entry, so a coarse filesystem
/// timestamp cannot keep serving the rules it replaced.
static CACHE: std::sync::Mutex<Vec<Cached>> = std::sync::Mutex::new(Vec::new());

/// One publication at a time: a dictionary read must not see the staged rules of a project save that has not committed.
static PUBLISH: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The dictionary read by a caller that already holds `PUBLISH`: the rules are then the committed ones of that instant.
fn read_dictionary_locked(dir: &Path) -> Result<Option<Vec<Entry>>, String> {
    const KEPT: usize = 4;

    let file = dictionary_file(dir);
    let meta = match std::fs::metadata(&file) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let (modified, len) = (meta.modified().ok(), meta.len());
    {
        let cache = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(hit) = cache.iter().find(|hit| hit.path == file && hit.modified == modified && hit.len == len) {
            return Ok(Some(hit.entries.clone()));
        }
    }
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let entries: Vec<Entry> = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut cache = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.retain(|hit| hit.path != file);
    cache.insert(0, Cached { path: file, modified, len, entries: entries.clone() });
    cache.truncate(KEPT);
    Ok(Some(entries))
}

/// Отпечаток всего, что попадает в `dictionary.json`: правка заметки, проверки или источника — тоже запись файла, а
/// отпечаток собранных правил (`pron_dict::content_key`) им безразличен, потому что на произношение они не влияют.
fn persistence_key(entries: &[Entry]) -> u64 {
    let mut h = blake3::Hasher::new();
    for e in entries {
        for part in [&e.id, &e.kind, &e.find, &e.say, &e.lang, &e.voice, &e.engine, &e.note, &e.source, &e.review] {
            h.update(&(part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
        h.update(&[e.enabled as u8, e.case_sensitive as u8, e.whole_word as u8]);
        h.update(b"\x1e");
    }
    let digest = h.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().unwrap_or([0; 8]))
}

/// A dictionary whose content is already written to its temp file, waiting to be put in place.
struct StagedDictionary {
    tmp: PathBuf,
    digest: u64,
}

/// What the writer last put in `dictionary.json`, so a dictionary that did not change is not written again.
struct Written {
    file: PathBuf,
    modified: Option<std::time::SystemTime>,
    len: u64,
    digest: u64,
}

static WRITTEN: LazyLock<std::sync::Mutex<Vec<Written>>> = LazyLock::new(Default::default);

/// Записать словарь, если он отличается от лежащего на диске, во временный файл рядом; в своё имя его ставит сохранение
/// проекта, когда убедилось, что проект пишется. Пустой словарь у проекта, где файла ещё нет, не создаётся: проект без
/// словаря остаётся одной папкой с одним файлом. Отличие определяется отпечатком содержимого, а не сравнением 26 МБ:
/// сохранение проекта идёт после каждой правки текста.
fn stage_dictionary(dir: &Path, entries: &[Entry]) -> Result<Option<StagedDictionary>, String> {
    let file = dictionary_file(dir);
    if entries.is_empty() && !file.exists() {
        return Ok(None);
    }
    let meta = std::fs::metadata(&file).ok();
    let (modified, len) = match &meta {
        Some(meta) => (meta.modified().ok(), meta.len()),
        None => (None, 0),
    };
    let digest = persistence_key(entries);
    {
        let written = WRITTEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if written.iter().any(|hit| hit.file == file && hit.modified == modified && hit.len == len && hit.digest == digest) {
            return Ok(None);
        }
    }
    let text = serde_json::to_string(entries).map_err(|e| e.to_string())?;
    let tmp = file.with_extension("json.tmp");
    write_synced(&tmp, text.as_bytes())?;
    Ok(Some(StagedDictionary { tmp, digest }))
}

/// Remember the dictionary now in place, so the next save of the same rules does not stage it again.
fn remember_dictionary(file: &Path, digest: u64) {
    CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|hit| hit.path != file);
    let meta = std::fs::metadata(file).ok();
    let mut written = WRITTEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    written.retain(|hit| hit.file != file);
    written.push(Written {
        file: file.to_path_buf(),
        modified: meta.as_ref().and_then(|meta| meta.modified().ok()),
        len: meta.as_ref().map_or(0, std::fs::Metadata::len),
        digest,
    });
}

fn load_unlocked(workspace: &Path, pid: &str) -> Result<SpeechProject, String> {
    if !is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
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
    for block in project.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
        if block.review == "approved" && block.approved_take.is_none() {
            block.approved_take = block.active.filter(|n| block.takes.iter().filter(|take| take.n == *n).count() == 1);
            block.approved_take_inferred = block.approved_take.is_some();
        }
    }
    Ok(project)
}

pub fn load(workspace: &Path, pid: &str) -> Result<SpeechProject, String> {
    load_with_revision(workspace, pid).map(|(project, _)| project)
}

/// The project with the revision both it and its dictionary were read at, as one snapshot: a save publishing meanwhile is
/// waited for, so an answer cannot pair a list with a revision that names a different content. The whole-project and
/// dictionary GET routes use it for the revision they answer with.
pub fn load_with_revision(workspace: &Path, pid: &str) -> Result<(SpeechProject, u64), String> {
    let _publishing = PUBLISH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    let dir = workspace.join(pid);
    recover_publication(&dir)?;
    let mut project = load_unlocked(workspace, pid)?;
    if project.dictionary.is_empty() {
        if let Some(entries) = read_dictionary_locked(&dir)? {
            project.dictionary = entries;
        }
    }
    let revision = crate::app::observe_revision(pid, &dir)?;
    Ok((project, revision))
}

/// Дописать словарь проекта из отдельного файла в уже разобранный проект. Непустой словарь внутри проекта.json —
/// запись старой версии, которая ещё не знает отдельного файла: ему и верим, а отдельный файл появится при первом
/// сохранении. Иначе словарь берётся из отдельного файла.
pub fn attach_dictionary(workspace: &Path, pid: &str, project: &mut SpeechProject) -> Result<(), String> {
    if !is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    let _publishing = PUBLISH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = workspace.join(pid);
    recover_publication(&dir)?;
    let mut current = load_unlocked(workspace, pid)?;
    let dictionary = read_dictionary_locked(&dir);
    if current.dictionary.is_empty() {
    if current.dictionary.is_empty() {
        if let Ok(Some(entries)) = &dictionary {
            current.dictionary = entries.clone();
        }
        }
    }
    *project = current;
    dictionary.map(|_| ())
}

/// Записать проект через ревизии (кто сохранил — окно, агент, задача — узнают все окна).
pub fn save(workspace: &Path, pid: &str, project: &SpeechProject) -> Result<(), String> {
    super::validation::validate(project)?;
    if !is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    // reads wait for the whole publication, rollback included: a dictionary GET must not see rules the project rejected
    let _publishing = PUBLISH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = workspace.join(pid);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    recover_publication(&dir)?;
    // в проект.json словарь не пишется: он уже в отдельном файле, а пустой массив оставляет поле для старых версий
    let mut thin = project.clone();
    thin.dictionary = Vec::new();
    let text = serde_json::to_string_pretty(&thin).map_err(|e| e.to_string())?;
    crate::app::save_with_revision(&dir, || {
        // Both files are written under their temp names first: a project that cannot be written must not leave the new
        // rules behind. The dictionary then waits for the project to take its name and is put back if it does not, so a
        // rejected save cannot change the rules under the revision it did not advance.
        let project_tmp = dir.join("project.json.tmp");
        write_synced(&project_tmp, text.as_bytes())?;
        let dictionary = dictionary_file(&dir);
        let backup = dictionary.with_extension("json.bak");
        let staged = stage_dictionary(&dir, &project.dictionary)?;
        let mut backup_made = false;
        if let Some(staged) = &staged {
            // a hard link keeps the rules to put back without removing the live file a running job reads, and without
            // copying 26 MB
            if dictionary.exists() {
                let _ = std::fs::remove_file(&backup);
                if let Err(link) = std::fs::hard_link(&dictionary, &backup) {
                    std::fs::copy(&dictionary, &backup).map_err(|e| format!("{}: {e}; the link failed: {link}", backup.display()))?;
                }
                backup_made = true;
            }
            let pending = dir.join("save.pending");
            let pending_tmp = dir.join("save.pending.tmp");
            let marker = if backup_made { b"dictionary old".as_slice() } else { b"dictionary new".as_slice() };
            write_synced(&pending_tmp, marker)?;
            std::fs::rename(&pending_tmp, &pending).map_err(|e| format!("{}: {e}", pending.display()))?;
            replace_file(&staged.tmp, &dictionary).map_err(|e| format!("{}: {e}", dictionary.display()))?;
        }
        match replace_file(&project_tmp, &dir.join("project.json")) {
            Ok(()) => {
                if backup_made {
                    if let Err(error) = std::fs::remove_file(&backup) {
                        tracing::warn!(path = %backup.display(), %error, "committed project save left a recovery backup");
                    }
                }
                if let Some(staged) = staged {
                    remember_dictionary(&dictionary, staged.digest);
                }
                let pending = dir.join("save.pending");
                if pending.exists() {
                    if let Err(error) = std::fs::remove_file(&pending) {
                        tracing::warn!(path = %pending.display(), %error, "committed project save left a recovery marker");
                    }
                }
                Ok(())
            }
            Err(error) => {
                let mut restore = String::new();
                if staged.is_some() {
                    if let Err(recovery) = recover_publication(&dir) {
                        restore = format!("; interrupted publication recovery failed: {recovery}");
                    }
                } else if project_tmp.exists() {
                    if let Err(cleanup) = std::fs::remove_file(&project_tmp) {
                        restore = format!("; temporary project file cleanup failed: {cleanup}");
                    }
                }
                Err(format!("{}: {error}{restore}", dir.display()))
            }
        }
    })
}

/// Only callers of `edit` share this read-modify-write lock; direct saves do not take it.
pub fn edit<R>(workspace: &Path, pid: &str, change: impl FnOnce(&mut SpeechProject) -> R) -> Result<R, String> {
    edit_checked(workspace, pid, |p| Ok(change(p)))
}

pub(super) fn edit_checked<R>(workspace: &Path, pid: &str, change: impl FnOnce(&mut SpeechProject) -> Result<R, String>) -> Result<R, String> {
    with_writer(workspace, pid, || {
        let mut project = load(workspace, pid)?;
        let out = change(&mut project)?;
        save(workspace, pid, &project)?;
        Ok(out)
    })
}

pub(crate) fn with_writer<R>(workspace: &Path, pid: &str, run: impl FnOnce() -> R) -> R {
    static WRITERS: LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let lock = WRITERS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(workspace.join(pid))
        .or_default()
        .clone();
    let _turn = lock.lock().unwrap_or_else(|p| p.into_inner());
    run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::project as sp;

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
        let mut attached = sp::from_text("Stale", "Old text", "Narrator");
        attach_dictionary(ws, "p4", &mut attached).unwrap();
        assert_eq!(
            attached.dictionary.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["inline"]
        );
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
    fn a_crashed_dictionary_publication_rolls_back_before_the_project_rename() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = "recover1";
        let mut old = sp::from_text("Old", "Hello", "Narrator");
        old.dictionary = vec![entry("old")];
        save(ws, pid, &old).unwrap();
        let dir = ws.join(pid);
        let dictionary = dictionary_file(&dir);
        let old_bytes = std::fs::read(&dictionary).unwrap();
        let mut new = old.clone();
        new.name = "New".into();
        new.dictionary = vec![entry("new")];
        let mut thin = new.clone();
        thin.dictionary.clear();
        std::fs::write(dir.join("project.json.tmp"), serde_json::to_vec(&thin).unwrap()).unwrap();
        std::fs::write(&dictionary, serde_json::to_vec(&new.dictionary).unwrap()).unwrap();
        std::fs::write(dictionary.with_extension("json.bak"), old_bytes).unwrap();
        std::fs::write(dir.join("save.pending"), b"dictionary old").unwrap();

        let recovered = load(ws, pid).unwrap();
        assert_eq!(recovered.name, "Old");
        assert_eq!(recovered.dictionary.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["old"]);
        assert!(!dir.join("save.pending").exists());
    }

    #[test]
    fn attaching_a_dictionary_reloads_its_project_under_the_same_snapshot_lock() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = "snapshot1";
        let mut old = sp::from_text("Old", "Hello", "Narrator");
        save(ws, pid, &old).unwrap();
        old.name = "New".into();
        old.dictionary = vec![entry("new")];
        save(ws, pid, &old).unwrap();

        let mut stale = sp::from_text("Stale", "Old text", "Narrator");
        attach_dictionary(ws, pid, &mut stale).unwrap();
        assert_eq!(stale.name, "New");
        assert_eq!(stale.dictionary.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["new"]);
    }

    #[test]
    fn a_crashed_dictionary_publication_keeps_both_files_after_the_project_rename() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = "recover2";
        let mut old = sp::from_text("Old", "Hello", "Narrator");
        old.dictionary = vec![entry("old")];
        save(ws, pid, &old).unwrap();
        let dir = ws.join(pid);
        let dictionary = dictionary_file(&dir);
        let old_bytes = std::fs::read(&dictionary).unwrap();
        let mut new = old.clone();
        new.name = "New".into();
        new.dictionary = vec![entry("new")];
        let mut thin = new.clone();
        thin.dictionary.clear();
        std::fs::write(path(ws, pid), serde_json::to_vec(&thin).unwrap()).unwrap();
        std::fs::write(&dictionary, serde_json::to_vec(&new.dictionary).unwrap()).unwrap();
        std::fs::write(dictionary.with_extension("json.bak"), old_bytes).unwrap();
        std::fs::write(dir.join("save.pending"), b"dictionary old").unwrap();

        let recovered = load(ws, pid).unwrap();
        assert_eq!(recovered.name, "New");
        assert_eq!(recovered.dictionary.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["new"]);
        assert!(!dir.join("save.pending").exists());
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
