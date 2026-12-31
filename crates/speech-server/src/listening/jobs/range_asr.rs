use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;
use serde_json::{json, Value};

use super::{apply_fixes, join_words, lp, merge_short, recognise_local, step, Line, ListenPaths, LocalPass};
use crate::app::PROJECT_CHANGED;
use crate::engines::models::AsrChoice;
use crate::jobs::check_cancelled;
use crate::listening::{storage, ListenProject};

const CONTEXT: f64 = 0.5;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::listening) struct Request {
    mode: String,
    rev: u64,
    recognition_generation: u64,
    start: f64,
    end: f64,
    #[serde(default)]
    engine: String,
    #[serde(default)]
    lang: String,
}

#[derive(PartialEq)]
pub(in crate::listening) struct Source {
    pub(in crate::listening) path: PathBuf,
    created: u64,
    duration: f64,
    size: u64,
    modified: SystemTime,
}

impl Source {
    pub(in crate::listening) fn version(&self, pid: &str, rev: u64, generation: u64, route: &str) -> Result<String, String> {
        let modified = self.modified.duration_since(SystemTime::UNIX_EPOCH).map_err(|e| e.to_string())?;
        let key = json!([pid, rev, generation, route, self.created, self.size, modified, self.path]);
        Ok(blake3::hash(key.to_string().as_bytes()).to_hex().to_string())
    }
    pub(in crate::listening) fn read(workspace: &Path, pid: &str, project: &ListenProject) -> Result<Self, String> {
        project.validate()?;
        if project.source.contains(':') || !lp::is_media(&project.source) {
            return Err(t!("listen-no-source"));
        }
        let path = storage::source_path(workspace, pid, project)?;
        let metadata = path.symlink_metadata().map_err(|e| e.to_string())?;
        let root = workspace.canonicalize().map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.len() == 0 || path.canonicalize().map_err(|e| e.to_string())? != root.join(pid).join(&project.source) {
            return Err(t!("listen-no-source"));
        }
        Ok(Self {
            path, created: project.created, duration: project.duration, size: metadata.len(),
            modified: metadata.modified().map_err(|e| e.to_string())?,
        })
    }
}

pub(in crate::listening) struct Preview {
    pid: String,
    request: Request,
    source: Source,
    pub(in crate::listening) settings: lp::Settings,
    prompt: Option<String>,
    base: ListenProject,
}

impl Request {
    pub(in crate::listening) fn prepare(
        mut self, workspace: &Path, pid: &str, project: ListenProject, revision: u64,
    ) -> Result<Preview, String> {
        if self.mode != "range_preview" || !crate::platform::workspace::is_pid(pid) {
            return Err("Invalid transcription mode or project id".into());
        }
        if self.rev > 9_007_199_254_740_991 || self.recognition_generation > 9_007_199_254_740_991 {
            return Err("Invalid rev or recognition_generation".into());
        }
        if self.rev != revision || self.recognition_generation != project.recognition_generation {
            return Err(format!("{PROJECT_CHANGED}: {}", t!("listen-recognition-changed")));
        }
        if !(self.start.is_finite() && self.end.is_finite() && project.duration.is_finite()
            && 0.0 <= self.start && self.start < self.end && self.end <= project.duration)
        {
            return Err(format!("Expected 0 <= start < end <= {}", project.duration));
        }
        let profile = project.settings.profiles.as_ref().and_then(|profiles| profiles.asr.as_ref());
        if let Some(profile) = profile {
            if (!self.engine.is_empty() && self.engine != project.settings.engine)
                || (!self.lang.is_empty() && self.lang != project.settings.lang)
            {
                return Err("Profile preview must use saved engine and language".into());
            }
            self.engine = profile.route_id.clone();
            self.lang = project.settings.lang.clone();
        } else if !matches!(self.engine.as_str(), "parakeet" | "nemotron" | "gigaam" | "whisper" | "tinyasr") {
            return Err(t!("listen-live-engine", engine = self.engine));
        }
        if self.lang != "auto" && (!(2..=3).contains(&self.lang.len()) || !self.lang.bytes().all(|c| c.is_ascii_lowercase())) {
            return Err(format!("Invalid ASR language: {}", self.lang));
        }
        let source = Source::read(workspace, pid, &project)?;
        let prompt = lp::whisper_prompt(&project);
        let selected = profile.is_some();
        let mut settings = project.settings.clone();
        if !selected {
            settings.lang = self.lang.clone();
            settings.engine = self.engine.clone();
        }
        Ok(Preview { pid: pid.into(), request: self, source, settings, prompt, base: project })
    }

    fn choice(&self, p: &ListenPaths) -> Result<AsrChoice, String> {
        let choice = crate::app::recognition::choice_of(&p.repo_root, &p.models_root, &self.lang, "Listening", &self.engine)?;
        // choice_of may select Whisper for a language Parakeet does not know.
        let actual = match &choice {
            AsrChoice::TinyAsr(_) => "tinyasr",
            AsrChoice::CrisperWhisper { .. } => "whisper",
            AsrChoice::Server { model, .. } => match model.id {
                "nemotron" => "nemotron",
                id if id.starts_with("gigaam") => "gigaam",
                id if id.starts_with("parakeet") => "parakeet",
                id => return Err(format!("Unexpected ASR model: {id}")),
            },
        };
        if actual != self.engine || !choice.knows(&self.lang) {
            return Err(t!("listen-gguf-lang", engine = self.engine.clone(), lang = self.lang.clone()));
        }
        Ok(choice)
    }

    fn lines(&self, lines: Vec<Line>, offset: f64, fixes: &[lp::Fix]) -> Result<Vec<Line>, String> {
        let mut selected = Vec::new();
        for mut line in lines {
            if line.words.is_empty() && !line.text.trim().is_empty() {
                line.start += offset;
                line.end += offset;
                if line.start < self.end && line.end > self.start {
                    line.start = line.start.max(self.start);
                    line.end = line.end.min(self.end);
                    line.speaker = "preview-0".into();
                    selected.push(line);
                }
                continue;
            }
            for word in &mut line.words {
                word.start += offset;
                word.end += offset;
                if !word.start.is_finite() || !word.end.is_finite() || word.end < word.start {
                    return Err("Invalid ASR word times".into());
                }
            }
            // A word straddling a boundary belongs to just one of two adjacent half-open selections.
            line.words.retain(|word| (self.start..self.end).contains(&word.start.midpoint(word.end)));
            if line.words.is_empty() {
                continue;
            }
            for word in &mut line.words {
                word.start = word.start.max(self.start);
                word.end = word.end.min(self.end);
            }
            line.start = line.words.iter().map(|w| w.start).fold(self.end, f64::min);
            line.end = line.words.iter().map(|w| w.end).fold(self.start, f64::max);
            line.text = join_words(&line.words);
            line.speaker = "preview-0".into();
            selected.push(line);
        }
        let mut lines = merge_short(selected);
        for (i, line) in lines.iter_mut().enumerate() {
            line.id = format!("preview-{i}");
            if apply_fixes(&mut line.words, fixes) > 0 {
                line.text = join_words(&line.words);
            }
        }
        Ok(lines)
    }
}

pub(super) fn route(choice: &AsrChoice) -> (&'static str, &'static str, Option<(&'static str, &'static str)>) {
    match choice {
        AsrChoice::Server { langid_choice, choice, model, .. } => (*choice, *langid_choice, Some((model.id, model.file))),
        AsrChoice::TinyAsr(choice) => (choice.backend(), choice.backend(), Some(("tinyasr", "gguf"))),
        AsrChoice::CrisperWhisper { langid_choice, choice, .. } => (*choice, *langid_choice, None),
    }
}

impl Preview {
    fn checked_revision(&self, workspace: &Path, pid: &str) -> Result<u64, String> {
        if pid != self.pid {
            return Err(format!("{PROJECT_CHANGED}: wrong project"));
        }
        let (project, revision) = storage::snapshot(workspace, pid)?;
        if revision < self.request.rev || revision > 9_007_199_254_740_991
            || project.recognition_generation != self.request.recognition_generation
            || project.settings != self.base.settings || project.made != self.base.made
            || project.origin != self.base.origin || project.key != self.base.key
            || project.version != self.base.version || project.source != self.base.source
            || Source::read(workspace, pid, &project)? != self.source
        {
            return Err(format!("{PROJECT_CHANGED}: {}", t!("listen-recognition-changed")));
        }
        Ok(revision)
    }

    fn verify(&self, workspace: &Path, pid: &str) -> Result<(), String> {
        if self.checked_revision(workspace, pid)? != self.request.rev {
            return Err(format!("{PROJECT_CHANGED}: {}", t!("listen-recognition-changed")));
        }
        Ok(())
    }

    pub(in crate::listening) fn run(self, p: &ListenPaths, pid: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
        check_cancelled()?;
        self.verify(&p.workspace, pid)?;
        let binding = crate::listening::model_routes::range_binding(p, &self.settings)?;
        let result = self.recognise(p, pid, progress)?;
        if crate::listening::model_routes::range_binding(p, &self.settings)? != binding {
            return Err(format!("{PROJECT_CHANGED}: {}", t!("listen-recognition-changed")));
        }
        crate::listening::model_routes::verify_packages(p, &self.base, None)?;
        check_cancelled()?;
        Ok(result)
    }

    fn recognise(&self, p: &ListenPaths, pid: &str, progress: &dyn Fn(Value)) -> Result<Value, String> {
        if let Some(selection) = self.settings.profiles.as_ref().and_then(|s| s.asr.as_ref()) {
            if crate::listening::model_routes::slotted(selection, "asr")? {
                return self.run_with(&p.workspace, pid, progress, |wav, _| {
                    let heard = crate::listening::model_routes::recognise(p, selection, wav, &self.settings.lang, self.prompt.clone())?;
                    let mut lines = super::local_lines(heard.segments, &[], &self.settings);
                    crate::listening::model_routes::align(p, &self.settings, wav, &mut lines)?;
                    Ok(lines)
                });
            }
        }
        let resolve = || match self.settings.profiles.as_ref().and_then(|s| s.asr.as_ref()) {
            Some(profile) => crate::listening::model_routes::asr(p, profile, &self.settings.lang).map(|pair| pair.0),
            None => self.request.choice(p),
        };
        let choice = resolve()?;
        self.run_with(&p.workspace, pid, progress, |wav, work| {
            let mut lines = recognise_local(p, &choice, wav, work, &self.settings, LocalPass::Preview, self.prompt.clone(), progress)?;
            crate::listening::model_routes::align(p, &self.settings, wav, &mut lines)?;
            check_cancelled()?;
            if route(&resolve()?) != route(&choice) {
                return Err(format!("{PROJECT_CHANGED}: {}", t!("listen-recognition-changed")));
            }
            Ok(lines)
        })
    }

    fn run_with(
        &self, workspace: &Path, pid: &str, progress: &dyn Fn(Value),
        recognise: impl FnOnce(&Path, &Path) -> Result<Vec<Line>, String>,
    ) -> Result<Value, String> {
        check_cancelled()?;
        self.verify(workspace, pid)?;
        let request = &self.request;
        let work = tempfile::Builder::new().prefix("listen-range-").tempdir().map_err(|e| e.to_string())?;
        let wav = work.path().join("region.wav");
        let offset = ((request.start - CONTEXT).max(0.0) * 1000.0).floor() / 1000.0;
        let end = (request.end + CONTEXT).min(self.source.duration);
        step(progress, t!("listen-step-audio"), 2);
        crate::audio::media::slice_window(&self.source.path, &wav, offset, end, 16_000)?;
        check_cancelled()?;
        step(progress, t!("listen-step-asr"), 45);
        self.verify(workspace, pid)?;
        check_cancelled()?;
        let heard = recognise(&wav, work.path())?;
        check_cancelled()?;
        let lines = request.lines(heard, offset, &self.base.fixes)?;
        let mut speakers = serde_json::Map::new();
        if !lines.is_empty() {
            speakers.insert("preview-0".into(), json!(t!("listen-speaker-n", n = 1i64)));
        }
        let result = json!({
            "project_id": pid, "rev": request.rev, "recognition_generation": request.recognition_generation,
            "start": request.start, "end": request.end, "engine": request.engine, "lang": request.lang,
            "lines": lines, "speakers": speakers,
        });
        check_cancelled()?;
        step(progress, t!("listen-step-done", lines = lines.len() as i64), 100);
        let revision = self.checked_revision(workspace, pid)?;
        check_cancelled()?;
        if revision != request.rev {
            return Ok(json!({"conflict": PROJECT_CHANGED, "current_rev": revision, "candidate": result}));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::wavio;
    use crate::jobs::{JobKind, JobMeta, JobQueue};
    use std::fs;

    const PID: &str = "recording1";

    fn fixture(workspace: &Path) -> Preview {
        let mut project = ListenProject::new("Interview", "source.wav", "private.wav");
        project.duration = 4.0;
        project.recognition_generation = 3;
        project.speakers.insert("0".into(), "Соколова".into());
        project.settings.engine = "openrouter".into();
        project.lines = vec![
            Line { id: "l0".into(), text: "Соколова".into(), speaker: "0".into(), start: 1.0, end: 1.5,
                words: vec![lp::Word { text: "Соколова".into(), start: 1.0, end: 1.5, cut: true }], ..Default::default() },
            Line { id: "l1".into(), text: "Hello".into(), speaker: "0".into(), start: 1.6, end: 2.0, ..Default::default() },
        ];
        storage::save(workspace, PID, &project).unwrap();
        let src = storage::project_dir(workspace, PID).join("source.wav");
        let mut samples = vec![0.0; 64_000];
        samples[16_000..32_000].fill(0.5);
        wavio::write_mono_f32(&src, &samples, 16_000).unwrap();
        let (project, rev) = storage::snapshot(workspace, PID).unwrap();
        Request {
            mode: "range_preview".into(), rev, recognition_generation: 3, start: 1.0, end: 2.0,
            engine: "whisper".into(), lang: "ru".into(),
        }.prepare(workspace, PID, project, rev).unwrap()
    }

    fn original(workspace: &Path) -> (Vec<u8>, Vec<u8>, (ListenProject, u64)) {
        let dir = storage::project_dir(workspace, PID);
        (fs::read(dir.join("source.wav")).unwrap(), fs::read(dir.join("project.json")).unwrap(), storage::snapshot(workspace, PID).unwrap())
    }

    fn phrase(text: &str, start: f64, end: f64) -> Line {
        Line { text: text.into(), start, end, speaker: "0".into(), words: lp::spread_words(text, start, end), ..Default::default() }
    }

    #[tokio::test]
    async fn two_jobs_return_only_the_selected_audio_and_keep_the_original_on_reopen() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let preview = fixture(ws);
        let before = original(ws);
        let queue = JobQueue::new();
        let mut work_dirs = Vec::new();
        for silent in [false, true] {
            let (project, rev) = storage::snapshot(ws, PID).unwrap();
            let mut request = Request { mode: "range_preview".into(), rev, recognition_generation: 3,
                start: 1.0, end: 2.0, engine: "whisper".into(), lang: "ru".into() };
            if silent {
                request.start = 3.0;
                request.end = 4.0;
                request.lang = "en".into();
            }
            let job = request.prepare(ws, PID, project, rev).unwrap();
            let workspace = ws.to_owned();
            let (send, received) = tokio::sync::oneshot::channel();
            let id = queue.enqueue(JobMeta::new(JobKind::Analyze, Some(PID)), Box::new(move |progress| {
                job.run_with(&workspace, PID, &|ev| progress(ev), |wav, work| {
                    assert_eq!(wav.parent(), Some(work));
                    assert!(!work.starts_with(&workspace));
                    let (samples, sr) = wavio::read_mono_f32(wav)?;
                    assert_eq!(sr, 16_000);
                    send.send(work.to_owned()).unwrap();
                    if silent {
                        assert_eq!(samples.len(), 24_000);
                        assert!(samples.iter().all(|x| *x == 0.0));
                        return Ok(Vec::new());
                    }
                    assert_eq!(samples.len(), 32_000);
                    assert_eq!((samples[7999], samples[8000], samples[23999], samples[24000]), (0.0, 0.5, 0.5, 0.0));
                    Ok(vec![phrase("контекст", 0.0, 0.25), phrase("Соколов", 0.375, 0.625),
                        Line { approx: true, ..phrase("Hi", 0.75, 1.25) }, phrase("extra", 1.375, 1.625)])
                })
            })).await.unwrap();
            let done = queue.wait(&id, 10).await.unwrap();
            assert_eq!(done["status"], "done", "{done}");
            assert_eq!(done["pid"], PID);
            let result = &done["result"];
            assert_eq!(result["project_id"], PID);
            assert_eq!(result["rev"], preview.request.rev);
            assert_eq!(result["recognition_generation"], 3);
            assert_eq!(result["engine"], "whisper");
            assert_eq!(result.as_object().unwrap().len(), 9);
            if silent {
                assert_eq!(result["lang"], "en");
                assert_eq!(result["lines"], json!([]));
                assert_eq!(result["speakers"], json!({}));
            } else {
                assert_eq!(result["lang"], "ru");
                assert_eq!(result["lines"].as_array().unwrap().len(), 1);
                let line = &result["lines"][0];
                assert_eq!(line["text"], "Соколов Hi");
                assert_eq!(line["approx"], true);
                assert_eq!(line["speaker"], "preview-0");
                assert_eq!(line["start"], 1.0);
                assert_eq!(line["end"], 1.75);
                assert_eq!(line["words"][0], json!({"start":1.0,"end":1.125,"text":"Соколов","cut":false}));
                assert!(!result.to_string().contains("Соколова"));
            }
            let work = received.await.unwrap();
            assert!(!work.exists());
            work_dirs.push(work);
            assert_eq!(original(ws), before);
        }
        assert_ne!(work_dirs[0], work_dirs[1]);
    }

    #[test]
    fn manual_edit_keeps_both_versions_only_for_the_same_recording_and_route() {
        for change in ["manual", "recognition", "route", "origin", "source"] {
            let root = tempfile::tempdir().unwrap();
            let ws = root.path();
            let preview = fixture(ws);
            let mut edited = None;
            let result = preview.run_with(ws, PID, &|_| {}, |_, _| {
                let (mut project, rev) = storage::snapshot(ws, PID)?;
                if change == "recognition" {
                    storage::commit_recognition(ws, PID, rev, project)?;
                } else {
                    project.lines[0].text = "Соколова-Иванова".into();
                    match change {
                        "route" => project.settings.engine = "parakeet".into(),
                        "origin" => project.origin = "other.wav".into(),
                        "source" => fs::write(&preview.source.path, b"replacement").unwrap(),
                        _ => {}
                    }
                    storage::save_exact(ws, PID, rev, &project)?;
                }
                edited = Some(original(ws));
                Ok(vec![phrase("Соколов", 0.5, 1.0)])
            });
            assert_eq!(original(ws), edited.unwrap());
            if change == "manual" {
                let (current, revision) = storage::snapshot(ws, PID).unwrap();
                assert_eq!(current.lines[0].text, "Соколова-Иванова");
                assert_eq!(preview.request.rev, revision - 1);
                let conflict = result.unwrap();
                assert_eq!(conflict["conflict"], "project_changed");
                assert_eq!(conflict["current_rev"], revision);
                assert!(conflict.get("lines").is_none());
                assert_eq!(conflict["candidate"]["rev"], preview.request.rev);
                assert_eq!(conflict["candidate"]["lines"][0]["text"], "Соколов");
                assert!(preview.run_with(ws, PID, &|_| {}, |_, _| panic!("stale start")).unwrap_err().starts_with(PROJECT_CHANGED));
            } else {
                assert!(result.unwrap_err().starts_with(PROJECT_CHANGED));
            }
        }
    }

    #[test]
    fn rejects_other_project_missing_engine_failure_and_changed_source() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let preview = fixture(ws);
        let before = original(ws);
        let paths = ListenPaths { workspace: ws.into(), repo_root: ws.into(), models_root: ws.join("models"), sortformer_onnx: ws.join("none") };
        assert!(preview.request.choice(&paths).is_err());
        assert!(!paths.models_root.exists());
        storage::save(ws, "recording2", &before.2.0).unwrap();
        let error = preview.run_with(ws, "recording2", &|_| {}, |_, _| panic!("wrong project")).unwrap_err();
        assert!(error.starts_with(PROJECT_CHANGED));
        let error = preview.run_with(ws, PID, &|_| {}, |_, _| Err("recognition failed".into())).unwrap_err();
        assert_eq!(error, "recognition failed");
        assert_eq!(original(ws), before);
        let error = preview.run_with(ws, PID, &|_| {}, |_, _| {
            wavio::write_mono_f32(&preview.source.path, &[0.0; 8000], 16_000)?;
            Ok(Vec::new())
        }).unwrap_err();
        assert!(error.starts_with(PROJECT_CHANGED));
        assert_eq!(original(ws).1, before.1);
    }

    #[tokio::test]
    async fn cancellation_during_recognition_does_not_publish_or_write() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let preview = fixture(ws);
        let before = original(ws);
        let queue = JobQueue::new();
        let (started, ready) = tokio::sync::oneshot::channel();
        let (resume, paused) = std::sync::mpsc::channel();
        let workspace = ws.to_owned();
        let id = queue.enqueue(JobMeta::new(JobKind::Analyze, Some(PID)), Box::new(move |_| {
            let result = preview.run_with(&workspace, PID, &|_| {}, |_, work| {
                started.send(work.to_owned()).unwrap();
                paused.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                Ok(vec![phrase("hello", 0.5, 1.25)])
            });
            assert_eq!(result.as_ref().unwrap_err(), crate::jobs::CANCELLED);
            result
        })).await.unwrap();
        let work = ready.await.unwrap();
        queue.cancel(&id).await.unwrap();
        resume.send(()).unwrap();
        let done = queue.wait(&id, 10).await.unwrap();
        assert_eq!(done["status"], "cancelled");
        assert!(done.get("result").is_none());
        assert!(!work.exists());
        assert_eq!(original(ws), before);
    }
}
