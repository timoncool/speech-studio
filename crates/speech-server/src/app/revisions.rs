use std::{
    collections::HashMap,
    path::Path,
    sync::{Mutex, OnceLock},
};

use serde_json::json;

use super::{context, events};

pub(crate) const PROJECT_CHANGED: &str = "project_changed";
const MAX_SAFE_REVISION: u64 = 9_007_199_254_740_991;

fn revision_file(dir: &Path) -> PathBuf {
    let pid = dir.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
    dir.parent().unwrap_or(dir).join(".speech-revisions").join(format!("{pid}.revision"))
}

fn stored_revision(dir: &Path) -> Result<u64, String> {
    let file = revision_file(dir);
    match std::fs::read_to_string(&file) {
        Ok(value) => value.trim().parse::<u64>().ok().filter(|rev| *rev <= MAX_SAFE_REVISION)
            .ok_or_else(|| format!("{}: invalid revision", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

fn persist_revision(dir: &Path, revision: u64) -> Result<(), String> {
    use std::io::Write;
    let file = revision_file(dir);
    let tmp = file.with_extension("revision.tmp");
    std::fs::create_dir_all(file.parent().unwrap_or(dir)).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut staged = std::fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    staged.write_all(revision.to_string().as_bytes()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    staged.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
    replace_file(&tmp, &file).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), windows_sys::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING | windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH) };
    if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(not(windows))]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> { std::fs::rename(from, to) }

#[derive(Default)]
struct Saves {
    rev: u64,
    last: String,
    /// The latest revision saved by anyone other than `last`.
    other: u64,
}

use std::path::PathBuf;

impl Saves {
    fn record(&mut self, actor: &str) -> u64 {
        if self.last != actor {
            self.other = self.rev;
            self.last = actor.to_string();
        }
        self.rev += 1;
        self.rev
    }

    fn only_by_since(&self, actor: &str, base: u64) -> bool {
        // A future base never matches; intervening saves must all belong to this actor.
        let others = if self.last == actor { self.other } else { self.rev };
        base <= self.rev && others <= base
    }
}

fn revisions() -> std::sync::MutexGuard<'static, HashMap<String, Saves>> {
    static REVISIONS: OnceLock<Mutex<HashMap<String, Saves>>> = OnceLock::new();
    REVISIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn revision(pid: &str) -> u64 {
    revisions().get(pid).map(|saves| saves.rev).unwrap_or(0)
}

pub(crate) fn observe_revision(pid: &str, dir: &Path) -> Result<u64, String> {
    let mut all = revisions();
    let saves = all.entry(pid.to_string()).or_default();
    if saves.rev == 0 {
        saves.rev = stored_revision(dir)?;
        saves.other = saves.rev;
        saves.last.clear();
    }
    Ok(saves.rev)
}

pub(crate) fn save_with_revision(dir: &Path, write: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let pid = dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let context::SaveOrigin { actor, expected, exact, job } = context::save_origin();
    // A job keeps the author that started it, but its saves count as another author's for a revision check: the
    // window's next save on the revision it knew then rebases its edits on the takes the job wrote instead of
    // overwriting them.
    let author = if job { format!("job/{actor}") } else { actor.clone() };
    let rev = {
        let mut revisions = revisions();
        let saves = revisions.entry(pid.clone()).or_default();
        if saves.rev == 0 {
            saves.rev = stored_revision(dir)?;
            saves.other = saves.rev;
        }
        // a page token names an exact revision: no intervening save is written over it, not even the same author's
        let stale = match exact {
            Some(base) => saves.rev != base,
            None => expected.is_some_and(|base| !saves.only_by_since(&author, base)),
        };
        if stale {
            context::record_conflict();
            return Err(format!("{PROJECT_CHANGED}: project {pid} is at revision {}", saves.rev));
        }
        if saves.rev >= MAX_SAFE_REVISION { return Err("project revision limit reached".into()); }
        let previous = saves.rev;
        let next = previous + 1;
        // Advance the durable guard before publishing project contents: a crash between these writes can
        // cause a harmless extra conflict, but can never make a pre-restart revision valid again.
        persist_revision(dir, next)?;
        if let Err(error) = write() {
            if previous == 0 {
                let file = revision_file(dir);
                let _ = std::fs::remove_file(file);
            } else {
                let _ = persist_revision(dir, previous);
            }
            return Err(error);
        }
        saves.record(&author)
    };
    context::record_save(rev);
    events::publish(json!({ "changed": "project", "pid": pid, "rev": rev, "by": actor, "job": job }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_tell_whether_one_author_alone_saved_after_a_revision() {
        let mut saves = Saves::default();
        assert!(saves.only_by_since("window:a", 0), "a project nobody saved");
        saves.record("window:a");
        saves.record("window:a");
        assert!(saves.only_by_since("window:a", 0) && !saves.only_by_since("agent", 0) && saves.only_by_since("agent", 2));
        saves.record("agent");
        saves.record("window:a");
        assert_eq!(saves.rev, 4);
        assert!(!saves.only_by_since("window:a", 2) && saves.only_by_since("window:a", 3));
        assert!(!saves.only_by_since("agent", 3) && saves.only_by_since("agent", 4));
        assert!(!saves.only_by_since("window:a", 5));
    }

    #[tokio::test]
    async fn a_revision_retained_from_before_restart_is_rejected() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().join("restartrev1");
        std::fs::create_dir_all(&dir).unwrap();
        let pid = "restartrev1";
        context::RequestContext::new("window:one".into(), None)
            .run(async { save_with_revision(&dir, || Ok(())).unwrap(); })
            .await;
        let stale = revision(pid);
        context::RequestContext::new("window:two".into(), None)
            .run(async { save_with_revision(&dir, || Ok(())).unwrap(); })
            .await;
        let current = revision(pid);
        revisions().remove(pid); // model a fresh server process with an empty in-memory table
        assert_eq!(observe_revision(pid, &dir).unwrap(), current);
        let called = std::cell::Cell::new(false);
        let result = context::RequestContext::new("window:one".into(), Some(stale))
            .run(async {
                save_with_revision(&dir, || { called.set(true); Ok(()) })
            }).await;
        assert!(result.unwrap_err().starts_with(PROJECT_CHANGED));
        assert!(!called.get(), "the retained pre-restart revision cannot overwrite the persisted project");
        assert_eq!(revision(pid), current);
    }

    #[tokio::test]
    async fn a_job_s_save_is_not_the_window_s_own_for_a_later_stale_put() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().join("jobrev1");
        std::fs::create_dir_all(&dir).unwrap();
        let dir2 = dir.clone();
        context::RequestContext::new("window:a".into(), None).run(async move {
            let work = context::carry(move || save_with_revision(&dir2, || Ok(())));
            tokio::task::spawn_blocking(work).await.unwrap().unwrap();
        }).await;
        let base = revision("jobrev1");
        let dir2 = dir.clone();
        context::RequestContext::new("window:a".into(), None).run(async move {
            let work = context::carry_job(move |_: ()| save_with_revision(&dir2, || Ok(())));
            tokio::task::spawn_blocking(move || work(())).await.unwrap().unwrap();
        }).await;
        assert_eq!(revision("jobrev1"), base + 1);
        // the window's PUT of the state it had before the job would erase the job's take
        let dir2 = dir.clone();
        let stale: Result<(), String> = context::RequestContext::new("window:a".into(), Some(base)).run(async move {
            let work = context::carry(move || save_with_revision(&dir2, || Ok(())));
            tokio::task::spawn_blocking(work).await.unwrap()
        }).await;
        assert!(stale.is_err() && stale.unwrap_err().starts_with(PROJECT_CHANGED), "a job's save is someone else's for a stale whole-project PUT");
    }

    #[tokio::test]
    async fn failed_writes_do_not_advance_the_revision_or_mark_the_request_saved() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(uuid::Uuid::new_v4().simple().to_string());
        let pid = dir.file_name().unwrap().to_str().unwrap();
        let request = context::RequestContext::new("api".into(), None);
        let outcome = request.outcome();
        request
            .run(async {
                assert_eq!(save_with_revision(&dir, || Err("disk full".into())), Err("disk full".into()));
                assert_eq!(revision(pid), 0);
                assert_eq!(outcome.saved_revision(), None);
                assert!(!outcome.conflicted());
                save_with_revision(&dir, || Ok(())).unwrap();
            })
            .await;
        assert_eq!(revision(pid), 1);
        assert_eq!(outcome.saved_revision(), Some(1));
    }

    #[tokio::test]
    async fn an_exact_revision_refuses_even_the_same_author_s_save_over_it() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(uuid::Uuid::new_v4().simple().to_string());
        context::RequestContext::new("agent".into(), None)
            .run(async { save_with_revision(&dir, || Ok(())).unwrap() })
            .await;
        let pid = dir.file_name().unwrap().to_str().unwrap();
        let base = revision(pid);
        // another save by the same author, as a second tool call would make
        context::RequestContext::new("agent".into(), None)
            .run(async { save_with_revision(&dir, || Ok(())).unwrap() })
            .await;
        let request = context::RequestContext::new("agent".into(), Some(base)).exact(Some(base));
        let called = std::cell::Cell::new(false);
        let result = request
            .run(async {
                save_with_revision(&dir, || {
                    called.set(true);
                    Ok(())
                })
            })
            .await;
        assert!(result.unwrap_err().starts_with(PROJECT_CHANGED), "the token names one exact revision");
        assert!(!called.get(), "the list read before the other save cannot replace it");
    }

    #[tokio::test]
    async fn a_conflict_never_calls_the_writer_and_marks_the_request_outcome() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(uuid::Uuid::new_v4().simple().to_string());
        context::RequestContext::new("agent".into(), None)
            .run(async {
                save_with_revision(&dir, || Ok(())).unwrap();
            })
            .await;
        let pid = dir.file_name().unwrap().to_str().unwrap();
        let request = context::RequestContext::new("window:one".into(), Some(0));
        let outcome = request.outcome();
        let called = std::cell::Cell::new(false);
        let result = request
            .run(async {
                save_with_revision(&dir, || {
                    called.set(true);
                    Ok(())
                })
            })
            .await;
        assert!(result.unwrap_err().starts_with(PROJECT_CHANGED));
        assert!(!called.get());
        assert!(outcome.conflicted());
        assert_eq!(outcome.saved_revision(), None);
        assert_eq!(revision(pid), 1);
    }

    #[tokio::test]
    async fn a_job_save_counts_as_another_author_so_the_window_rebases_on_its_takes() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(uuid::Uuid::new_v4().simple().to_string());
        let pid = dir.file_name().unwrap().to_str().unwrap();
        // the window saves the project it has read
        context::RequestContext::new("window:one".into(), Some(0))
            .run(async {
                save_with_revision(&dir, || Ok(())).unwrap();
            })
            .await;
        let base = revision(pid);
        // the voicing job the window started saves a take while the window's edits wait to be saved
        let job = context::RequestContext::new("window:one".into(), None)
            .run(async {
                let dir = dir.clone();
                context::carry_job(move |()| save_with_revision(&dir, || Ok(())))
            })
            .await;
        job(()).unwrap();
        assert_eq!(revision(pid), base + 1);
        // the window's save on the revision it knew is now a conflict: the frontend merges its edits over the take
        let called = std::cell::Cell::new(false);
        let result = context::RequestContext::new("window:one".into(), Some(base))
            .run(async {
                save_with_revision(&dir, || {
                    called.set(true);
                    Ok(())
                })
            })
            .await;
        assert!(result.unwrap_err().starts_with(PROJECT_CHANGED), "a job's save is another author's for the revision check");
        assert!(!called.get(), "the window's stale copy is not written over the take");
        assert_eq!(revision(pid), base + 1);
    }
}
