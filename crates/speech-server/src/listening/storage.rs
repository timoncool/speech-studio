//! Listening project persistence and file availability, outside the project model.

use super::project::{ListenProject, KIND};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// One publication at a time: a read of the project and the revision it names must not see a save that has not committed.
static PUBLISH: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn project_dir(workspace: &Path, pid: &str) -> PathBuf {
    workspace.join(pid)
}

pub fn load(workspace: &Path, pid: &str) -> Result<ListenProject, String> {
    if !crate::platform::workspace::is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    let p = crate::platform::workspace::project_file(workspace, pid);
    let text = std::fs::read_to_string(&p).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            t!("project-missing", pid = pid.to_string())
        } else {
            format!("{}: {e}", p.display())
        }
    })?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    if v.get("kind").and_then(Value::as_str) != Some(KIND) {
        return Err(format!("project {pid} is not a listening project"));
    }
    serde_json::from_value(v).map_err(|e| format!("{}: {e}", p.display()))
}

/// The project as stored and the revision both the file and its content were read at, under the publication guard: an
/// answer cannot pair the body of one save with the revision of another, and a save publishing meanwhile is waited for.
pub fn load_value_with_revision(workspace: &Path, pid: &str) -> Result<(Value, u64), String> {
    if !crate::platform::workspace::is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    let _publishing = PUBLISH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let p = crate::platform::workspace::project_file(workspace, pid);
    let text = std::fs::read_to_string(&p).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            t!("project-missing", pid = pid.to_string())
        } else {
            format!("{}: {e}", p.display())
        }
    })?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    if v.get("kind").and_then(Value::as_str) != Some(KIND) {
        return Err(format!("project {pid} is not a listening project"));
    }
    Ok((v, crate::app::revision(pid)))
}

pub fn save(workspace: &Path, pid: &str, project: &ListenProject) -> Result<(), String> {
    let _publishing = PUBLISH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    save_published(workspace, pid, project)
}

/// Publish an edit only when it was based on the current recognition run. The generation check
/// and publication share the same guard as recognition saves, so a completed run cannot be lost.
pub fn save_if_recognition(
    workspace: &Path,
    pid: &str,
    project: &mut ListenProject,
    expected_recognition: u64,
) -> Result<(), String> {
    let _publishing = PUBLISH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let was = load(workspace, pid)?;
    if was.recognition != expected_recognition {
        return Err(format!(
            "{}: the recording was recognised again ({} -> {}): read the transcript again",
            crate::app::PROJECT_CHANGED,
            expected_recognition,
            was.recognition
        ));
    }
    project.kind = KIND.into();
    project.source = was.source;
    save_published(workspace, pid, project)
}

fn save_published(workspace: &Path, pid: &str, project: &ListenProject) -> Result<(), String> {
    project.validate()?;
    let dir = project_dir(workspace, pid);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let text = serde_json::to_string_pretty(project).map_err(|e| e.to_string())?;
    // a reader of the project and its revision waits for the publication, as a reader of a Speech project does
    crate::app::save_with_revision(&dir, || {
        crate::platform::fs::write_atomic(&dir.join("project.json"), text.as_bytes())
    })
}

/// Файл записи проекта.
pub fn source_path(workspace: &Path, pid: &str, project: &ListenProject) -> Result<PathBuf, String> {
    let p = project_dir(workspace, pid).join(&project.source);
    if project.source.is_empty() || !p.is_file() {
        return Err(t!("listen-no-source"));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listening_read_names_the_revision_its_body_was_read_at() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = format!("listen{}", uuid::Uuid::new_v4().simple());
        let mut project = ListenProject::new("Recording", "in.wav", "file");
        save(ws, &pid, &project).unwrap();
        let (body, rev) = load_value_with_revision(ws, &pid).unwrap();
        assert_eq!(rev, 1, "a project saved once is at revision 1");
        assert_eq!(body["name"], "Recording");
        project.name = "Renamed".into();
        save(ws, &pid, &project).unwrap();
        let (body, rev) = load_value_with_revision(ws, &pid).unwrap();
        assert_eq!(rev, 2, "the revision and the body advance together");
        assert_eq!(body["name"], "Renamed");
    }

    #[test]
    fn stale_recognition_edits_cannot_replace_a_newer_transcript() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = format!("listen{}", uuid::Uuid::new_v4().simple());
        let mut original = ListenProject::new("Recording", "in.wav", "file");
        save(ws, &pid, &original).unwrap();
        let mut stale_edit = original.clone();
        stale_edit.name = "Edited".into();

        let mut recognized = original;
        recognized.recognition += 1;
        recognized.lines.push(super::super::project::Line::default());
        save(ws, &pid, &recognized).unwrap();

        let error = save_if_recognition(ws, &pid, &mut stale_edit, 0).unwrap_err();
        assert!(error.starts_with(crate::app::PROJECT_CHANGED));
        let saved = load(ws, &pid).unwrap();
        assert_eq!(saved.recognition, 1);
        assert_eq!(saved.lines.len(), 1);
        assert_eq!(saved.name, "Recording");
    }
}
