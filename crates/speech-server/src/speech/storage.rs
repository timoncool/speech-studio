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

fn read_dictionary(dir: &Path) -> Result<Option<Vec<Entry>>, String> {
    // wait for a save that is publishing its project and dictionary together: its rules are not current until it commits
    let _publishing = PUBLISH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    read_dictionary_locked(dir)
}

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
    std::fs::write(&tmp, text.as_bytes()).map_err(|e| format!("{}: {e}", tmp.display()))?;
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
    serde_json::from_value(v).map_err(|e| format!("{}: {e}", p.display()))
}

pub fn load(workspace: &Path, pid: &str) -> Result<SpeechProject, String> {
    let mut project = load_unlocked(workspace, pid)?;
    attach_dictionary(workspace, pid, &mut project)?;
    Ok(project)
}

/// The project with the revision both it and its dictionary were read at, as one snapshot: a save publishing meanwhile is
/// waited for, so an answer cannot pair a list with a revision that names a different content. The whole-project and
/// dictionary GET routes use it for the revision they answer with.
pub fn load_with_revision(workspace: &Path, pid: &str) -> Result<(SpeechProject, u64), String> {
    let _publishing = PUBLISH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut project = load_unlocked(workspace, pid)?;
    if project.dictionary.is_empty() {
        if let Some(entries) = read_dictionary_locked(&workspace.join(pid))? {
            project.dictionary = entries;
        }
    }
    Ok((project, crate::app::revision(pid)))
}

/// Дописать словарь проекта из отдельного файла в уже разобранный проект. Непустой словарь внутри проекта.json —
/// запись старой версии, которая ещё не знает отдельного файла: ему и верим, а отдельный файл появится при первом
/// сохранении. Иначе словарь берётся из отдельного файла.
pub fn attach_dictionary(workspace: &Path, pid: &str, project: &mut SpeechProject) -> Result<(), String> {
    if project.dictionary.is_empty() {
        if let Some(entries) = read_dictionary(&workspace.join(pid))? {
            project.dictionary = entries;
        }
    }
    Ok(())
}

/// Записать проект через ревизии (кто сохранил — окно, агент, задача — узнают все окна).
pub fn save(workspace: &Path, pid: &str, project: &SpeechProject) -> Result<(), String> {
    super::validation::validate(project)?;
    // reads wait for the whole publication, rollback included: a dictionary GET must not see rules the project rejected
    let _publishing = PUBLISH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = workspace.join(pid);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // в проект.json словарь не пишется: он уже в отдельном файле, а пустой массив оставляет поле для старых версий
    let mut thin = project.clone();
    thin.dictionary = Vec::new();
    let text = serde_json::to_string_pretty(&thin).map_err(|e| e.to_string())?;
    crate::app::save_with_revision(&dir, || {
        // Both files are written under their temp names first: a project that cannot be written must not leave the new
        // rules behind. The dictionary then waits for the project to take its name and is put back if it does not, so a
        // rejected save cannot change the rules under the revision it did not advance.
        let project_tmp = dir.join("project.json.tmp");
        std::fs::write(&project_tmp, text.as_bytes()).map_err(|e| format!("{}: {e}", project_tmp.display()))?;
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
            std::fs::rename(&staged.tmp, &dictionary).map_err(|e| format!("{}: {e}", dictionary.display()))?;
        }
        match std::fs::rename(&project_tmp, dir.join("project.json")) {
            Ok(()) => {
                if backup_made {
                    let _ = std::fs::remove_file(&backup);
                }
                if let Some(staged) = staged {
                    remember_dictionary(&dictionary, staged.digest);
                }
                Ok(())
            }
            Err(error) => {
                let mut restore = String::new();
                if staged.is_some() {
                    // the live path is never left absent: the backup replaces the new rules in one rename
                    CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|hit| hit.path != dictionary);
                    let restored = if backup_made { std::fs::rename(&backup, &dictionary) } else { std::fs::remove_file(&dictionary) };
                    if let Err(e) = restored {
                        restore = format!("; the dictionary was not put back either: {e}");
                    }
                }
                Err(format!("{}: {error}{restore}", dir.display()))
            }
        }
    })
}

/// Only callers of `edit` share this read-modify-write lock; direct saves do not take it.
pub fn edit<R>(workspace: &Path, pid: &str, change: impl FnOnce(&mut SpeechProject) -> R) -> Result<R, String> {
    static WRITERS: LazyLock<std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<std::sync::Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let lock = WRITERS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(pid.to_string())
        .or_default()
        .clone();
    let _turn = lock.lock().unwrap_or_else(|p| p.into_inner());
    let mut project = load(workspace, pid)?;
    let out = change(&mut project);
    save(workspace, pid, &project)?;
    Ok(out)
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


