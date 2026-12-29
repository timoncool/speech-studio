use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;
use serde_json::{json, Value};

use super::{bare, quietest, snap_cut, Line, ListenProject, Word, SNAP_BEFORE, SNAP_FRAME};
use crate::app::PROJECT_CHANGED;
use crate::audio::wavio;
use crate::listening::storage;

#[derive(Deserialize)]
#[serde(tag = "mode", deny_unknown_fields)]
pub(in crate::listening) enum Request {
    #[serde(rename = "cue_bounds")]
    Bounds { rev: u64, recognition_generation: u64, cues: Vec<Cue> },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::listening) struct Cue {
    id: String,
    text: String,
    start: f64,
    end: f64,
    actor: Option<String>,
}

fn source(ws: &Path, pid: &str, project: &ListenProject) -> Result<(PathBuf, u64, SystemTime), String> {
    let name = &project.source;
    if name.contains(['/', '\\', ':']) || !super::lp::is_media(name) {
        return Err("Invalid recording name".into());
    }
    let path = storage::source_path(ws, pid, project)?;
    let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Expected a regular recording file".into());
    }
    Ok((path, meta.len(), meta.modified().map_err(|e| e.to_string())?))
}

impl Request {
    pub(in crate::listening) fn run(self, ws: &Path, pid: &str) -> Result<Value, String> {
        let Self::Bounds { rev, recognition_generation, cues } = self;
        let mut ids = BTreeSet::new();
        let mut previous = 0.0;
        if cues.is_empty() || rev > 9_007_199_254_740_991 || recognition_generation > 9_007_199_254_740_991 {
            return Err("Expected cues and safe revision and generation numbers".into());
        }
        for cue in &cues {
            if cue.id.trim().is_empty() || !ids.insert(&cue.id) || cue.text.trim().is_empty()
                || !cue.start.is_finite() || !cue.end.is_finite() || cue.start < previous || cue.end <= cue.start
            {
                return Err(format!("Invalid or out-of-order cue {}", cue.id));
            }
            previous = cue.start;
        }
        let (project, revision) = storage::snapshot(ws, pid)?;
        project.validate_generation()?;
        if rev != revision || recognition_generation != project.recognition_generation {
            return Err(format!("{PROJECT_CHANGED}: stale cue request"));
        }
        let original = source(ws, pid, &project)?;
        let path = &original.0;
        let (samples, rate) = if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wav")) {
            wavio::read_mono_f32(path)?
        } else {
            let work = tempfile::tempdir().map_err(|e| e.to_string())?;
            let wav = work.path().join("source.wav");
            crate::audio::media::to_16k_mono(path, &wav)?;
            wavio::read_mono_f32(&wav)?
        };
        if rate == 0 || samples.is_empty() || samples.iter().any(|s| !s.is_finite()) {
            return Err("Invalid recording samples".into());
        }
        let results = propose(&project, &cues, &samples, rate)?;
        let (current, current_rev) = storage::snapshot(ws, pid)?;
        if current_rev != rev || current != project || source(ws, pid, &current)
            .map_err(|e| format!("{PROJECT_CHANGED}: {e}"))? != original
        {
            return Err(format!("{PROJECT_CHANGED}: recording changed during alignment"));
        }
        Ok(json!({ "rev": rev, "recognition_generation": recognition_generation, "cues": results }))
    }
}

struct Token<'a> {
    line: &'a Line,
    word: &'a Word,
    key: String,
    marked: bool,
}

fn propose(project: &ListenProject, cues: &[Cue], samples: &[f32], rate: u32) -> Result<Vec<Value>, String> {
    let duration = samples.len() as f64 / rate as f64;
    let marks: BTreeSet<_> = project.speaker_marks.iter().map(|m| (&m.line_id, m.word_index)).collect();
    let mut words = Vec::new();
    for line in project.shown() {
        for (index, word) in line.words.iter().enumerate() {
            if !word.start.is_finite() || !word.end.is_finite() || word.start < 0.0 || word.end <= word.start {
                return Err(format!("Invalid word interval in {}", line.id));
            }
            words.push(Token { line, word, key: bare(&word.text), marked: marks.contains(&(&line.id, index)) });
        }
    }
    words.sort_by(|a, b| a.word.start.total_cmp(&b.word.start));
    // A long overlapping turn can begin several words before the candidate.
    let mut ends = vec![0.0_f64];
    for token in &words {
        ends.push(ends[ends.len() - 1].max(token.word.end));
    }

    let mut results = Vec::with_capacity(cues.len());
    let mut left = 0.0_f64;
    for (index, cue) in cues.iter().enumerate() {
        let right = cues.get(index + 1).map_or(duration, |next| next.start.min(duration));
        let mut row = json!({"id":cue.id, "before":[cue.start, cue.end]});
        let decision = if cue.end > duration {
            Err(("unsupported", "outside_recording"))
        } else if left > cue.start || right < cue.end {
            Err(("review", "cue_overlap"))
        } else {
            candidate(project, cue, &words, &ends, (left, right), samples, rate)
        };
        left = left.max(cue.end);
        match decision {
            Ok((start, end)) => {
                row["suggested"] = json!([start, end]);
                row["state"] = json!("ready");
                row["reason"] = json!("words_and_pause");
                left = left.max(end);
            }
            Err((state, reason)) => {
                row["state"] = json!(state);
                row["reason"] = json!(reason);
            }
        }
        results.push(row);
    }
    Ok(results)
}

fn candidate(
    project: &ListenProject, cue: &Cue, words: &[Token<'_>], ends: &[f64],
    (left, right): (f64, f64), samples: &[f32], rate: u32,
) -> Result<(f64, f64), (&'static str, &'static str)> {
    const MAX_SHIFT: f64 = 1.5;
    let keys: Vec<_> = cue.text.split_whitespace().map(bare).filter(|s| !s.is_empty()).collect();
    if keys.is_empty() {
        return Err(("unsupported", "no_words"));
    }
    let first = words.partition_point(|t| t.word.start < (cue.start - MAX_SHIFT).max(left));
    let stop = words.partition_point(|t| t.word.start < (cue.end + MAX_SHIFT).min(right));
    let mut matches = words[first..stop].windows(keys.len()).enumerate().filter(|(_, span)| {
        (span[0].word.start - cue.start).abs() <= MAX_SHIFT
            && (span[keys.len() - 1].word.end - cue.end).abs() <= MAX_SHIFT
            && span.iter().map(|t| &t.key).eq(keys.iter())
    });
    let Some((offset, span)) = matches.next() else {
        return Err(("unsupported", "no_exact_match"));
    };
    if matches.next().is_some() {
        return Err(("review", "repeated_phrase"));
    }
    if span.iter().any(|t| t.word.cut || t.line.approx || t.line.flag.is_some()) {
        return Err(("unsupported", "unreliable_words"));
    }
    let speaker = &span[0].line.speaker;
    if span.iter().any(|t| t.marked || &t.line.speaker != speaker)
        || cue.actor.as_deref().is_some_and(|actor| actor.trim() != project.speaker_name(speaker))
    {
        return Err(("review", "speaker_conflict"));
    }
    let start = span[0].word.start;
    let end = span[span.len() - 1].word.end;
    let index = first + offset;
    let lower = left.max(ends[index]);
    let upper = words.get(index + span.len()).map_or(right, |next| right.min(next.word.start));
    if start < lower || end > upper || span.windows(2).any(|pair| pair[0].word.end > pair[1].word.start) {
        return Err(("review", "speech_overlap"));
    }

    // Interpolated alignment alone is not evidence: every timestamp must belong to an exact token.
    let written: Vec<_> = keys.iter().map(String::as_str).collect();
    // A partial repeat at either edge of the search window must not steal an aligned word.
    let heard: Vec<_> = span.iter().map(|t| (t.word.text.clone(), t.word.start, t.word.end)).collect();
    let times = dub_captions::word_align::align_words(&written, &heard, start, end);
    if !times.into_iter().eq(span.iter().map(|t| (t.word.start, t.word.end))) {
        return Err(("review", "uncertain_alignment"));
    }

    let sample = |time: f64| (time * rate as f64) as usize;
    for token in span {
        let sound = &samples[sample(token.word.start)..sample(token.word.end).min(samples.len())];
        if sound.is_empty() || sound.iter().map(|&s| s * s).sum::<f32>() <= 1e-6 * sound.len() as f32 {
            return Err(("unsupported", "silent_word"));
        }
    }
    let (a, b) = snap_cut(samples, rate, start, end);
    let pad = (2.0 * SNAP_FRAME).min((end - start) / 3.0);
    let onset = quietest(samples, rate, start + pad, SNAP_BEFORE, 0.0);
    let release = quietest(samples, rate, end - pad, 0.0, SNAP_BEFORE);
    let a = if a < start { a } else { onset };
    let b = if b > end { b } else { release };
    let before = lower <= a && a < start;
    let after = end < b && b <= upper;
    if !before && !after || !before && start - lower > SNAP_FRAME || !after && upper - end > SNAP_FRAME {
        return Err(("unsupported", "no_clear_pause"));
    }
    Ok((if before { a } else { start }, if after { b } else { end }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_bilingual_phrases_follow_document_order_and_their_own_pauses() {
        let mut project = ListenProject::new("test", "source.wav", "");
        let mut samples = vec![0.0; 4000];
        let mut cues = Vec::new();
        for (id, start) in [("z", 0.5), ("a", 2.5)] {
            let end = start + 0.5;
            samples[(start * 1000.0) as usize..(end * 1000.0) as usize].fill(0.4);
            project.lines.push(Line {
                id: id.into(), start, end, text: "Hello мир".into(), speaker: "Lee".into(),
                words: vec![
                    Word { text: "Hello".into(), start, end: start + 0.25, cut: false },
                    Word { text: "мир".into(), start: start + 0.25, end, cut: false },
                ],
                ..Default::default()
            });
            cues.push(Cue { id: id.into(), text: "Hello!\nМир.".into(), start: start + 0.3, end: end + 0.3, actor: Some("Lee".into()) });
        }
        let rows = propose(&project, &cues, &samples, 1000).unwrap();
        for (row, cue) in rows.iter().zip(&cues) {
            assert_eq!(row["id"], cue.id);
            assert_eq!(row["before"], json!([cue.start, cue.end]));
            assert_eq!(row["state"], "ready", "{row}");
            let start = row["suggested"][0].as_f64().unwrap();
            let end = row["suggested"][1].as_f64().unwrap();
            assert!((cue.start - 0.56..cue.start - 0.3).contains(&start));
            assert!((cue.end - 0.3..cue.end).contains(&end));
        }
        cues[0].start = 1.5;
        cues[0].end = 2.0;
        let row = &propose(&project, &cues[..1], &samples, 1000).unwrap()[0];
        assert_eq!(row["reason"], "repeated_phrase");
        assert!(row.get("suggested").is_none());
        cues[0].end = 2.9;
        let rows = propose(&project, &cues, &samples, 1000).unwrap();
        assert!(rows.iter().all(|r| r["reason"] == "cue_overlap" && r.get("suggested").is_none()));
    }

    #[test]
    fn no_adjustment_on_background_silence_uncertain_words_or_other_speech() {
        let mut project = ListenProject::new("test", "source.wav", "");
        let cues = [Cue { id: "one".into(), text: "yes".into(), start: 0.4, end: 0.9, actor: Some("A".into()) }];
        let check = |project: &ListenProject, samples: &[f32], reason: &str| {
            let rows = propose(project, &cues, samples, 1000).unwrap();
            assert_eq!(rows[0]["reason"], reason);
            assert!(rows[0].get("suggested").is_none());
        };
        let music: Vec<_> = (0..1500).map(|i| (i as f32 * 0.6283185).sin()).collect();
        check(&project, &music, "no_exact_match");
        project.lines.push(Line {
            text: "yes".into(), speaker: "A".into(), start: 0.5, end: 1.0,
            words: vec![Word { text: "yes".into(), start: 0.5, end: 1.0, cut: false }],
            ..Default::default()
        });
        check(&project, &music, "no_clear_pause");
        check(&project, &[0.0; 1500], "silent_word");
        project.lines[0].approx = true;
        check(&project, &music, "unreliable_words");
        project.lines[0].approx = false;
        project.lines[0].speaker = "B".into();
        check(&project, &music, "speaker_conflict");
        project.lines[0].speaker = "A".into();
        project.lines.push(Line {
            text: "no".into(), speaker: "B".into(), start: 0.7, end: 1.2,
            words: vec![Word { text: "no".into(), start: 0.7, end: 1.2, cut: false }],
            ..Default::default()
        });
        check(&project, &music, "speech_overlap");
    }
}
