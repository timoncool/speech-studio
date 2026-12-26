//! Listening project persistence and file availability, outside the project model.

use super::project::{ListenProject, KIND};
use serde_json::Value;
use std::path::{Path, PathBuf};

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
    let project: ListenProject = serde_json::from_value(v).map_err(|e| format!("{}: {e}", p.display()))?;
    project.validate_generation()?;
    Ok(project)
}

pub(super) fn snapshot(workspace: &Path, pid: &str) -> Result<(ListenProject, u64), String> {
    if !crate::platform::workspace::is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    let dir = project_dir(workspace, pid);
    let revision = crate::app::project_revision_at(&dir)?;
    let project = load(workspace, pid);
    if crate::app::project_revision_at(&dir)? != revision {
        return Err(format!("{}: project {pid} changed during read", crate::app::PROJECT_CHANGED));
    }
    Ok((project?, revision))
}

pub(super) fn save_exact(workspace: &Path, pid: &str, revision: u64, project: &ListenProject) -> Result<(), String> {
    crate::app::with_exact_project_revision(revision, || save(workspace, pid, project))
}

pub(super) fn commit_recognition(workspace: &Path, pid: &str, revision: u64, mut project: ListenProject) -> Result<(), String> {
    project.validate_generation()?;
    project.recognition_generation += 1;
    save_exact(workspace, pid, revision, &project)
}

pub fn save(workspace: &Path, pid: &str, project: &ListenProject) -> Result<(), String> {
    project.validate()?;
    if !crate::platform::workspace::is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    let dir = project_dir(workspace, pid);
    let text = serde_json::to_string_pretty(project).map_err(|e| e.to_string())?;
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
    use crate::listening::project::{Line, Made};

    #[test]
    fn legacy_snapshot_rejects_late_jobs_and_counts_identical_recognitions() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = "recording1";
        let dir = project_dir(ws, pid);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("project.json");
        std::fs::write(&path, r#"{"kind":"listening","version":1,"source":"source.wav"}"#).unwrap();
        let (mut result, base) = snapshot(ws, pid).unwrap();
        assert_eq!((result.recognition_generation, base), (0, 0));
        let mut user = result.clone();
        user.reference = "new reference".into();
        user.source = "new.wav".into();
        save(ws, pid, &user).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        result.lines.push(Line { id: "l0".into(), text: "hello".into(), ..Default::default() });
        result.made = Some(Made { by: "parakeet".into(), at: 123, lang: "en".into(), ..Default::default() });
        let error = commit_recognition(ws, pid, base, result.clone()).unwrap_err();
        assert!(error.starts_with(crate::app::PROJECT_CHANGED));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(snapshot(ws, pid).unwrap(), (user.clone(), 1));

        let (mut fresh, revision) = snapshot(ws, pid).unwrap();
        fresh.lines = result.lines;
        fresh.made = result.made;
        commit_recognition(ws, pid, revision, fresh.clone()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let error = commit_recognition(ws, pid, revision, fresh.clone()).unwrap_err();
        assert!(error.starts_with(crate::app::PROJECT_CHANGED));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        fresh.recognition_generation = 1;
        assert_eq!(snapshot(ws, pid).unwrap(), (fresh.clone(), 2));
        let (repeat, revision) = snapshot(ws, pid).unwrap();
        commit_recognition(ws, pid, revision, repeat).unwrap();
        fresh.recognition_generation = 2;
        assert_eq!(snapshot(ws, pid).unwrap(), (fresh, 3));
    }

    #[test]
    fn exhausted_generation_does_not_save() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = "recording2";
        let mut project = ListenProject::new("test", "source.wav", "original");
        project.recognition_generation = 9_007_199_254_740_991;
        save(ws, pid, &project).unwrap();
        let path = project_dir(ws, pid).join("project.json");
        let bytes = std::fs::read(&path).unwrap();
        let (result, revision) = snapshot(ws, pid).unwrap();
        assert!(commit_recognition(ws, pid, revision, result).unwrap_err().contains("recognition_generation"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(snapshot(ws, pid).unwrap(), (project, revision));
    }
}
