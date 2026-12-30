//! The journal (VideoSOS `journal.rs`): what agents changed and what the window told the person, kept across restarts in
//! `<root>/journal.jsonl`. An agent's change is kept as facts (what was done, to what kind of thing, its name) for the
//! window to put into words of its language; a message the window showed is kept in the words it was shown in.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use axum::extract::Path as UrlPath;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// How many of the latest lines are kept.
pub const KEPT: usize = 500;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Line {
    pub id: u64,
    /// Milliseconds since 1970.
    pub at: i64,
    /// `agent` for a change an agent or the assistant made, `studio` for a message the window showed.
    pub source: String,
    /// `work`, `done`, `error` or `agent`.
    pub tone: String,
    pub verb: String,
    pub kind: String,
    pub target: String,
    pub text: String,
    // Older writers also tagged messages with event/type or a session envelope.
    #[serde(flatten, skip_serializing)]
    pub(crate) context: serde_json::Map<String, serde_json::Value>,
}

impl Line {
    fn redact(&mut self) -> bool {
        if self.source != "agent" || !matches!(self.kind.as_str(), "key" | "proxy" | "dictionary") {
            return false;
        }
        let changed = !self.target.is_empty() || !self.text.is_empty();
        self.target = String::new();
        self.text = String::new();
        changed
    }
}

/// A bad row disqualifies the entire file from migration, not the other rows from display or export.
pub(super) fn parse_rows(data: &[u8]) -> (Vec<Line>, Option<Vec<u8>>) {
    let mut lines = Vec::new();
    let mut replacement = Vec::new();
    let mut changed = false;
    let mut valid = true;
    for (index, row) in data.split_inclusive(|&byte| byte == b'\n').enumerate() {
        if row.iter().all(u8::is_ascii_whitespace) {
            replacement.extend_from_slice(row);
            continue;
        }
        let Ok(mut line) = serde_json::from_slice::<Line>(row) else {
            // Serde's error can include the offending value.
            tracing::error!("[ERROR] journal.jsonl:{}: invalid journal entry", index + 1);
            valid = false;
            continue;
        };
        if !row.trim_ascii_start().starts_with(b"{") {
            tracing::error!("[ERROR] journal.jsonl:{}: expected an object", index + 1);
            valid = false;
            continue;
        }
        if line.redact() {
            changed = true;
            // Keep unknown fields on disk without adding them to the API or the report.
            let rewritten = serde_json::from_slice::<serde_json::Value>(row).and_then(|mut stored| {
                for field in ["target", "text"] {
                    if let Some(value) = stored.get_mut(field) {
                        *value = json!("");
                    }
                }
                serde_json::to_writer(&mut replacement, &stored)
            });
            if rewritten.is_err() {
                tracing::error!("[ERROR] journal.jsonl:{}: cannot rewrite journal entry", index + 1);
                valid = false;
            }
            replacement.push(b'\n');
        } else {
            replacement.extend_from_slice(row);
        }
        line.project_content();
        lines.push(line);
    }
    (lines, (valid && changed).then_some(replacement))
}

struct Journal {
    root: PathBuf,
    path: PathBuf,
    lines: Mutex<Vec<Line>>,
    /// The next line's id: it only grows, so an id a window has seen is never given to another line.
    next: AtomicU64,
}

static JOURNAL: OnceLock<Journal> = OnceLock::new();

/// Opens the journal of the studio's root once at start; a line that does not read is reported and skipped.
pub fn open(root: &Path) {
    JOURNAL.get_or_init(|| load(root));
}

fn load(root: &Path) -> Journal {
    let path = root.join("journal.jsonl");
    let lines = match std::fs::read(&path) {
        Ok(data) => {
            let (lines, replacement) = parse_rows(&data);
            if let Some(bytes) = replacement {
                if let Err(error) = crate::platform::fs::write_atomic(&path, &bytes) {
                    tracing::error!("[ERROR] could not redact journal.jsonl on disk: {error}");
                }
            }
            lines
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            tracing::error!("[ERROR] {}: {error}", path.display());
            Vec::new()
        }
    };
    let next = lines.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    Journal { root: root.to_path_buf(), path, lines: Mutex::new(lines), next: AtomicU64::new(next) }
}

fn journal() -> Result<&'static Journal, String> {
    JOURNAL.get().ok_or_else(|| "the journal is not open".to_string())
}

/// The name of a project (Speech or Listening) the journal names instead of its id.
pub fn project_name(pid: &str) -> Option<String> {
    project_name_in(&journal().ok()?.root.join("workspace"), pid)
}

pub(super) fn project_name_in(workspace: &Path, pid: &str) -> Option<String> {
    let visible = || match crate::AppState::check_import(workspace, pid) {
        Ok(()) => true,
        Err(error) if error == crate::AppState::IMPORT_PENDING => false,
        Err(error) => {
            tracing::warn!("journal project visibility: {error}");
            false
        }
    };
    if !visible() {
        return None;
    }
    let text = std::fs::read_to_string(crate::platform::workspace::project_file(workspace, pid)).ok()?;
    if !visible() {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(&text).ok()?.get("name")?.as_str().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string)
}

pub(super) fn encode_lines(lines: &[Line]) -> Result<String, String> {
    let mut text = String::new();
    for line in lines {
        text.push_str(&serde_json::to_string(line).map_err(|e| e.to_string())?);
        text.push('\n');
    }
    Ok(text)
}

fn write_all(j: &Journal, lines: &[Line]) -> Result<(), String> {
    crate::platform::fs::write_atomic(&j.path, encode_lines(lines)?.as_bytes())
}

fn append(path: &Path, row: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().create(true).read(true).append(true).open(path)?;
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            file.write_all(b"\n")?;
        }
    }
    writeln!(file, "{row}")
}

/// Writes a line, keeping the latest ones, and tells the windows.
pub fn note(line: Line) -> Result<Line, String> {
    note_in(journal()?, line)
}

fn note_in(j: &Journal, mut line: Line) -> Result<Line, String> {
    line.redact();
    line.project_content();
    let line = {
        let mut lines = j.lines.lock().unwrap_or_else(|p| p.into_inner());
        let line = Line { id: j.next.fetch_add(1, Ordering::Relaxed), at: chrono::Utc::now().timestamp_millis(), ..line };
        lines.push(line.clone());
        if lines.len() > KEPT {
            let extra = lines.len() - KEPT;
            lines.drain(..extra);
            write_all(j, &lines)?;
        } else {
            let row = serde_json::to_string(&line).map_err(|e| e.to_string())?;
            append(&j.path, &row).map_err(|e| format!("{}: {e}", j.path.display()))?;
        }
        line
    };
    crate::app::events::publish(json!({ "changed": "journal", "by": crate::app::context::current_actor() }));
    Ok(line)
}

/// An agent's change, journaled; a failure to write is logged, the change itself stands.
pub fn agent_change(verb: &str, kind: &str, target: &str) {
    let line = Line { source: "agent".into(), tone: "agent".into(), verb: verb.into(), kind: kind.into(), target: target.into(), ..Default::default() };
    if let Err(e) = note(line) {
        tracing::error!("[ERROR] the journal did not take an agent's change ({verb} {kind}): {e}");
    }
}

fn failed(e: String) -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, e).into_response()
}

/// GET /journal: the lines, oldest first.
pub async fn read() -> Response {
    match journal() {
        Ok(j) => Json(j.lines.lock().unwrap_or_else(|p| p.into_inner()).clone()).into_response(),
        Err(e) => failed(e),
    }
}

/// POST /journal: a line of the window (`studio`, its text) or of an agent (verb and kind).
pub async fn write(Json(line): Json<Line>) -> Response {
    let complete = match line.source.as_str() {
        "agent" => !line.verb.is_empty() && !line.kind.is_empty(),
        "studio" => !line.text.trim().is_empty() && matches!(line.tone.as_str(), "work" | "done" | "error" | "agent"),
        _ => false,
    };
    if !complete {
        return (StatusCode::BAD_REQUEST, "a journal line is an agent's change (verb and kind) or a window's message (text and tone work, done, error or agent)").into_response();
    }
    match note(line) {
        Ok(line) => Json(line).into_response(),
        Err(e) => failed(e),
    }
}

/// DELETE /journal: every line.
pub async fn clear() -> Response {
    let result = journal().and_then(|j| {
        let mut lines = j.lines.lock().unwrap_or_else(|p| p.into_inner());
        lines.clear();
        write_all(j, &lines)
    });
    match result {
        Ok(()) => {
            crate::app::events::publish(json!({ "changed": "journal" }));
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => failed(e),
    }
}

/// DELETE /journal/{id}: one line.
pub async fn remove(UrlPath(id): UrlPath<u64>) -> Response {
    let result = journal().and_then(|j| {
        let mut lines = j.lines.lock().unwrap_or_else(|p| p.into_inner());
        let before = lines.len();
        lines.retain(|l| l.id != id);
        if lines.len() == before {
            return Ok(false);
        }
        write_all(j, &lines).map(|()| true)
    });
    match result {
        Ok(true) => {
            crate::app::events::publish(json!({ "changed": "journal" }));
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => (StatusCode::NOT_FOUND, "no such journal line").into_response(),
        Err(e) => failed(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_service_tags_are_checked_before_unknown_fields_are_discarded() {
        let rows = [
            json!({"id":1,"source":"studio","event":"recording","text":"hidden-message"}),
            json!({"id":2,"source":"agent","sessionParameters":{"token":"hidden-key"},"target":"hidden-target"}),
            json!({"id":3,"source":"studio","text":"Book saved"}),
        ];
        let data = rows.map(|row| row.to_string()).join("\n");
        let (lines, replacement) = parse_rows(data.as_bytes());
        assert!(replacement.is_none());
        let report = encode_lines(&lines).unwrap();
        assert!(!report.contains("hidden-"));
        assert!(report.contains("Book saved"));
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn diagnostics_and_new_lines_share_the_private_event_boundary() {
        let root = tempfile::tempdir().unwrap();
        let hidden = json!({"kind":"managed_take","label":"closed-label","path":"closed-path"});
        let old = json!({"id":8,"source":"studio","tone":"error","text":hidden.to_string()});
        let data = format!("{old}\n");
        let (lines, rewrite) = parse_rows(data.as_bytes());
        assert!(rewrite.is_none());
        assert_eq!(lines[0].id, 8);
        assert!(!encode_lines(&lines).unwrap().contains("closed-"));
        let journal = load(root.path());
        let added = note_in(&journal, Line {
            source: "agent".into(), kind: "performance".into(), verb: "update".into(),
            target: "closed-label".into(), text: "closed-error".into(), ..Default::default()
        }).unwrap();
        assert!(added.target.is_empty() && added.text.is_empty());
        assert!(!std::fs::read_to_string(journal.path).unwrap().contains("closed-"));
    }

    #[test]
    fn migration_preserves_order_metadata_and_unknown_fields_and_runs_once() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("journal.jsonl");
        let long = "unmarked123".repeat(12);
        let mut rows = [
            json!({"id":15,"at":123,"source":"agent","tone":"agent","verb":"set","kind":"key",
                "target":long,"text":"shortOpaque","future":{"values":[1,true,"keep"]}}),
            json!({"id":8,"at":124,"source":"studio","tone":"done","kind":"key","text":"Сохранено","custom":42}),
            json!({"id":9,"at":125,"source":"agent","tone":"agent","verb":"update","kind":"proxy",
                "target":"http://user:opaquePass@localhost","text":"opaquePass","extra":"keep"}),
            json!({"id":10,"source":"agent","kind":"setting","target":"voice_speed","text":"unchanged"}),
        ];
        let original = rows.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
        std::fs::write(&path, original).unwrap();
        for index in [0, 2] {
            rows[index]["target"] = json!("");
            rows[index]["text"] = json!("");
        }
        let mut expected = rows.to_vec();
        let mut ids = vec![15, 8, 9, 10];
        for next in [16, 17] {
            let journal = load(root.path());
            assert_eq!(journal.next.load(Ordering::Relaxed), next);
            let lines = journal.lines.lock().unwrap();
            assert_eq!(lines.iter().map(|line| line.id).collect::<Vec<_>>(), ids);
            assert_eq!(lines[1].text, "Сохранено");
            assert_eq!(lines[3].target, "voice_speed");
            assert_eq!(lines[3].text, "unchanged");
            let disk = std::fs::read_to_string(&path).unwrap();
            for secret in [&long[..80], "shortOpaque", "opaquePass"] {
                assert!(!disk.contains(secret));
                assert!(!encode_lines(&lines).unwrap().contains(secret));
            }
            assert_eq!(disk.lines().map(|row| serde_json::from_str::<serde_json::Value>(row).unwrap()).collect::<Vec<_>>(), expected);
            assert!(parse_rows(disk.as_bytes()).1.is_none());
            drop(lines);
            if next == 16 {
                let added = note_in(&journal, Line {
                    source: "agent".into(), tone: "agent".into(), verb: "set".into(), kind: "key".into(),
                    target: long.clone(), text: "shortOpaque".into(), ..Default::default()
                }).unwrap();
                assert_eq!(added.id, 16);
                assert!(added.target.is_empty() && added.text.is_empty());
                ids.push(16);
                expected.push(json!(added));
            }
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn append_separates_unterminated_rows_even_without_migration() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("journal.jsonl");
        let clean = r#"{"id":7,"source":"studio","text":"original"}"#;
        for suffix in ["", "\n", "\n{\"id\":"] {
            let original = format!("{clean}{suffix}");
            std::fs::write(&path, &original).unwrap();
            let journal = load(root.path());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
            let added = note_in(&journal, Line { source: "studio".into(), tone: "done".into(), text: "new".into(), ..Default::default() }).unwrap();
            let separator = if original.ends_with('\n') { "" } else { "\n" };
            let row = serde_json::to_string(&added).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{original}{separator}{row}\n"));
            let reopened = load(root.path());
            let lines = reopened.lines.lock().unwrap();
            assert_eq!(lines.iter().map(|line| (line.id, line.text.as_str())).collect::<Vec<_>>(), [(7, "original"), (8, "new")]);
        }
    }

    #[test]
    fn damaged_or_clean_files_are_not_replaced() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("journal.jsonl");
        for data in ["", "  \r\n", r#"{ "source":"agent", "kind":"key", "target":"" }"#] {
            std::fs::write(&path, data).unwrap();
            load(root.path());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
            assert!(parse_rows(data.as_bytes()).1.is_none());
        }
        let data = br#"{"id":5,"source":"agent","kind":"key","target":"unsavedSecret"}
{"id":"malformedSecret"}
{"id":6,"source":"studio","text":"ordinary text"}
{"source":"agent","kind":"proxy","text":"unfinishedSecret"#;
        std::fs::write(&path, data).unwrap();
        let journal = load(root.path());
        let lines = journal.lines.lock().unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].target, "");
        assert_eq!(lines[1].text, "ordinary text");
        assert_eq!(journal.next.load(Ordering::Relaxed), 7);
        assert_eq!(std::fs::read(&path).unwrap(), data.as_slice());
    }

    #[cfg(windows)]
    #[test]
    fn failed_atomic_replacement_still_leaves_only_redacted_lines_in_memory() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("journal.jsonl");
        let data = r#"{"id":12,"source":"agent","kind":"proxy","target":"opaqueUrl","text":"opaquePass"}"#;
        std::fs::write(&path, data).unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        let journal = load(root.path());
        drop(lock);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
        let lines = journal.lines.lock().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].target, "");
        assert_eq!(lines[0].text, "");
        assert_eq!(journal.next.load(Ordering::Relaxed), 13);
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
