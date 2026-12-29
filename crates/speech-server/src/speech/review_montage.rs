use super::{jobs::{self, Placer, SR}, project::{self, SpeechProject}, SpeechPaths};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub(super) fn digest(value: &Value) -> String {
    blake3::hash(value.to_string().as_bytes()).to_hex().to_string()
}

pub(super) struct Inputs {
    pub project: SpeechProject,
    pub snapshot: String,
    pub status: Vec<String>,
    hashes: Vec<String>,
}

impl Inputs {
    pub fn read(p: &SpeechPaths, pid: &str) -> Result<Self, String> {
        Self::read_until(p, pid, || Ok(()))
    }

    pub fn read_until(p: &SpeechPaths, pid: &str, check: impl Fn() -> Result<(), String>) -> Result<Self, String> {
        check()?;
        let project = super::load(&p.workspace, pid)?;
        let (selected, problems) = jobs::export_selection(p, pid, &project, None)?;
        let selected: HashSet<_> = selected.iter().map(|b| &b.id).collect();
        let problems: HashMap<_, _> = problems.iter().map(|v| (v["block"].as_str().unwrap(), v["state"].as_str().unwrap())).collect();
        let mut hashes = Vec::new();
        let mut status = Vec::new();
        let mut hash = blake3::Hasher::new();
        hash.update(digest(&json!([pid, project.settings, project.cast_fx, project.tracks])).as_bytes());
        for chapter in &project.chapters {
            for b in &chapter.blocks {
                check()?;
                let state = if selected.contains(&b.id) {
                    problems.get(b.id.as_str()).copied().unwrap_or("ready")
                } else { "skipped" };
                let take = b.takes.iter().find(|t| Some(t.n) == b.active);
                let mut audio = blake3::Hasher::new();
                if let Some(t) = take {
                    if !super::naming::safe_file(&t.file) || t.file.contains(':') {
                        return Err(format!("invalid take for {}", b.id));
                    }
                    match std::fs::File::open(jobs::takes_dir(p, pid).join(&t.file)) {
                        Ok(mut file) => { std::io::copy(&mut file, &mut audio).map_err(|e| e.to_string())?; }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => { audio.update(b"missing"); }
                        Err(e) => return Err(e.to_string()),
                    }
                }
                let key = digest(&json!([chapter.id, b.id, b.active, take, audio.finalize().to_hex().as_str(),
                    b.speaker, b.lang, b.text, b.start, b.end, b.pause_ms, b.cut_previous, b.mix,
                    project.fx_of(b), project::active_approved(b), state]));
                hash.update(key.as_bytes());
                hashes.push(key);
                status.push(state.to_owned());
            }
        }
        Ok(Self { project, status, hashes, snapshot: hash.finalize().to_hex().to_string() })
    }
}

pub(super) struct Row {
    pub id: String,
    pub chapter: String,
    pub speaker: String,
    pub lang: String,
    pub approved: bool,
    pub take: Option<u32>,
    pub status: String,
    pub at: usize,
    pub end: usize,
    len: usize,
    pub words: Vec<(String, f64, f64)>,
    pub fingerprint: String,
    pub cut_previous: bool,
    pub measured_pause: std::sync::Mutex<Option<Value>>,
}

impl Row {
    pub fn audible(&self) -> bool { self.end > self.at }

    pub fn join(&self, next: &Row) -> String {
        digest(&json!([self.id, next.id]))
    }
}

pub(super) fn build(p: &SpeechPaths, pid: &str, input: &Inputs) -> Result<Vec<Row>, String> {
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let project = &input.project;
    let mut placer = Placer::new(project, SR);
    let mut rows: Vec<Row> = Vec::new();
    let mut last: Option<usize> = None;
    for chapter in &project.chapters {
        for b in &chapter.blocks {
            let i = rows.len();
            let take = b.takes.iter().find(|t| Some(t.n) == b.active);
            let mut row = Row {
                id: b.id.clone(), chapter: chapter.id.clone(), speaker: b.speaker.clone(),
                lang: take.and_then(|t| t.spoken_lang.clone()).filter(|s| !s.is_empty())
                    .unwrap_or_else(|| project.lang_of(b).to_owned()),
                approved: project::active_approved(b), take: b.active, status: input.status[i].clone(),
                at: 0, end: 0, len: 0, words: Vec::new(), fingerprint: input.hashes[i].clone(),
                cut_previous: b.cut_previous,
                measured_pause: Default::default(),
            };
            if matches!(row.status.as_str(), "ready" | "duration" | "modified") {
                let clip = jobs::render_block(p, pid, work.path(), &mut placer, b)?;
                row.at = clip.at;
                row.len = clip.samples.len();
                row.end = row.at + row.len;
                row.words = clip.words;
                if let Some(index) = last {
                    let prev = &mut rows[index];
                    if b.cut_previous && row.at < prev.end && row.at > prev.at {
                        prev.end = row.at;
                        jobs::retain_before(&mut prev.words, row.at);
                    }
                }
                last = Some(i);
            }
            rows.push(row);
        }
    }
    for row in &mut rows {
        row.fingerprint = digest(&json!([row.fingerprint, row.len, row.end - row.at, row.lang]));
    }
    Ok(rows)
}

// A window can contain more than two voices; include all intersecting clips in export order.
pub(super) fn windows(
    p: &SpeechPaths, pid: &str, input: &Inputs, rows: &[Row], indices: &[usize], work: &Path,
) -> Result<Vec<Vec<f32>>, String> {
    let mut windows = Vec::new();
    for &i in indices {
        let (left, right) = (&rows[i], &rows[i + 1]);
        let start = left.end.min(right.at).saturating_sub(2 * SR as usize).max(left.at.min(right.at));
        let end = (right.at + 2 * SR as usize).min(right.end.max(left.end));
        if end - start > 30 * SR as usize { return Err("preview gap exceeds 30 seconds".into()); }
        windows.push((start, vec![0.0; end - start]));
    }
    mix_windows(p, pid, input, rows, work, &mut windows, |_, _| Ok(()))?;
    Ok(windows.into_iter().map(|(_, mix)| mix).collect())
}

pub(super) fn mix_windows(
    p: &SpeechPaths, pid: &str, input: &Inputs, rows: &[Row], work: &Path,
    windows: &mut [(usize, Vec<f32>)],
    mut inspect: impl FnMut(&Row, &mut Vec<f32>) -> Result<(), String>,
) -> Result<(), String> {
    let mut placer = Placer::new(&input.project, SR);
    for (row, b) in rows.iter().zip(input.project.blocks()) {
        if !row.audible() { continue; }
        if !windows.iter().any(|(start, mix)| *start < row.at + row.len && start + mix.len() > row.at) {
            let take = b.takes.iter().find(|t| Some(t.n) == b.active).ok_or("missing take")?;
            placer.place(b, take.fit_lead, row.len);
            continue;
        }
        let clip = jobs::render_block(p, pid, work, &mut placer, b)?;
        if clip.at != row.at || clip.samples.len() != row.len { return Err("montage changed".into()); }
        let mut samples = clip.samples;
        if row.end < row.at + row.len {
            let original = samples.clone();
            jobs::cut_tail(&mut samples, 0, &original, row.end - row.at);
        }
        inspect(row, &mut samples)?;
        for (start, mix) in windows.iter_mut() {
            let from = row.at.max(*start);
            let to = (row.at + samples.len()).min(*start + mix.len());
            for k in from..to {
                mix[k - *start] += samples[k - row.at];
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn fixture(p: &SpeechPaths, pid: &str, count: usize) -> SpeechProject {
    let mut project = project::from_lines("Book", &"Two words.\n".repeat(count), "Reader");
    project.settings.level_pieces = false;
    let dir = jobs::takes_dir(p, pid);
    std::fs::create_dir_all(&dir).unwrap();
    for (i, b) in project.chapters[0].blocks.iter_mut().enumerate() {
        let file = format!("{i}.wav");
        let samples = vec![0.25; SR as usize];
        std::fs::write(dir.join(&file), crate::audio::wavio::encode_wav(&samples, SR as i32, 1)).unwrap();
        b.review = "approved".into();
        b.approved_take = Some(1);
        b.active = Some(1);
        b.takes.push(project::Take {
            file, n: 1, duration: 1.0, text: "Original words.".into(),
            qc: Some(crate::audio::qc::Check {
                timed: vec![("Two".into(), 0.1, 0.3), ("words".into(), 0.5, 0.8)],
                ..Default::default()
            }), ..Default::default()
        });
    }
    project
}

#[test]
fn export_samples_and_retained_words_not_estimated_cut_duration() {
    let root = tempfile::tempdir().unwrap();
    let p = SpeechPaths { workspace: root.path().join("workspace"), repo_root: root.path().into(),
        models_root: root.path().join("models"), voices_dir: root.path().join("voices") };
    let pid = project::new_id();
    let mut book = fixture(&p, &pid, 4);
    let mut last = book.chapters[0].blocks.pop().unwrap();
    last.start = None;
    book.chapters.push(project::Chapter { id: project::new_id(), blocks: vec![last], ..Default::default() });
    let blocks = &mut book.chapters[0].blocks;
    blocks[2].hidden = true;
    blocks[0].text = "One [pause 2s] two".into();
    blocks[0].pause_ms = Some(-200);
    let t = &mut blocks[0].takes[0];
    t.duration = 4.0;
    t.cut = Some([0.25, 3.75]);
    t.qc.as_mut().unwrap().timed = vec![("outside".into(),0.0,0.1),("One".into(),0.6,0.9),("two".into(),3.1,3.45)];
    let mut data = vec![0.0; 96000];
    data[12000..24000].fill(0.25);
    data[72000..84000].fill(0.25);
    std::fs::write(jobs::takes_dir(&p, &pid).join(&t.file), crate::audio::wavio::encode_wav(&data, 24000, 1)).unwrap();
    for cut in [false,true] {
        book.chapters[0].blocks[1].cut_previous = cut;
        super::save(&p.workspace, &pid, &book).unwrap();
        let input = Inputs::read(&p, &pid).unwrap();
        let rows = build(&p, &pid, &input).unwrap();
        let mut placer = Placer::new(&book, SR);
        let first = jobs::render_block(&p, &pid, root.path(), &mut placer, &book.chapters[0].blocks[0]).unwrap();
        let second = jobs::render_block(&p, &pid, root.path(), &mut placer, &book.chapters[0].blocks[1]).unwrap();
        assert_eq!(first.samples.len(), 75360);
        assert_eq!(second.at, first.samples.len() - 4800);
        assert_eq!(rows[1].at, second.at);
        assert_eq!(rows[0].end, if cut { second.at } else { first.samples.len() });
        assert_eq!(rows[0].words, first.words[..if cut { 1 } else { 2 }]);
        assert!((rows[0].words[0].1 - 0.17).abs() < 0.001);
        assert_eq!(rows[2].status, "skipped");
        assert_eq!(rows[3].at, second.at + 72000);
        assert_eq!(jobs::timeline_for(&p, &pid, &book).unwrap()[1]["start"], 3.3);
        let preview = windows(&p, &pid, &input, &rows, &[0], root.path()).unwrap();
        let mut expected = first.samples.clone();
        if cut { jobs::cut_tail(&mut expected, 0, &first.samples, second.at); }
        expected.resize(second.at + second.samples.len(), 0.0);
        for (out, sample) in expected[second.at..].iter_mut().zip(second.samples) { *out += sample; }
        assert_eq!(preview[0], expected[second.at - 48000..]);
    }
    book.settings.timeline = true;
    let b = &mut book.chapters[0].blocks[1];
    b.start = Some(4.0);
    b.end = Some(5.0);
    b.takes[0].fit_lead = 0.25;
    super::save(&p.workspace, &pid, &book).unwrap();
    assert_eq!(build(&p, &pid, &Inputs::read(&p, &pid).unwrap()).unwrap()[1].at, 90000);
}
