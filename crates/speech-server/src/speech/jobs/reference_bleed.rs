use super::{sp, Block, SpeechPaths, Take, Value};
use crate::audio::qc;
use crate::voices::ref_pick::Word;
use serde_json::json;

fn tokens(text: &str, lang: &str) -> Result<Vec<String>, String> {
    let (text, _) = qc::said_alike(text, "", lang)?;
    Ok(qc::normalize_in(&text, lang))
}

fn timed_tokens(words: &[Word], lang: &str) -> Result<Option<(Vec<String>, Vec<[f64; 2]>)>, String> {
    let mut tokens_out = Vec::new();
    let mut ranges = Vec::new();
    let mut previous = 0.0;
    for word in words {
        if !word.start.is_finite() || !word.end.is_finite() || word.start < previous || word.end <= word.start {
            return Ok(None);
        }
        let normalized = tokens(&word.word, lang)?;
        if normalized.len() != 1 {
            return Ok(None);
        }
        tokens_out.extend(normalized);
        ranges.push([word.start, word.end]);
        previous = word.end;
    }
    Ok(Some((tokens_out, ranges)))
}

pub(super) fn hints(p: &SpeechPaths, block: &Block, take: &Take) -> Result<Vec<Value>, String> {
    let Some(check) = take.qc.as_ref().filter(|check| check.text_checked) else { return Ok(Vec::new()) };
    let Some(spoken) = take.spoken_text.as_deref().filter(|s| !s.trim().is_empty()) else { return Ok(Vec::new()) };
    let Some(sp::TakeOrigin::Rendered { voice: sp::VoiceOrigin::Library { audio_revision, reference_revision, .. }, .. }) = &take.origin else {
        return Ok(Vec::new());
    };
    let Some(words) = crate::voices::words_for_recording(&p.voices_dir, &take.voice, audio_revision)? else {
        return Ok(Vec::new());
    };
    let lang = take.spoken_lang.as_deref().unwrap_or("auto");
    let (expected, heard) = qc::said_alike(spoken, &check.heard, lang)?;
    let expected = qc::normalize_in(&expected, lang);
    let heard = qc::normalize_in(&heard, lang);
    let timed: Vec<Word> = check.timed.iter().map(|(word, start, end)| Word {
        word: word.clone(), start: *start, end: *end,
    }).collect();
    let Some((timed_heard, take_ranges)) = timed_tokens(&timed, lang)? else { return Ok(Vec::new()) };
    let Some((reference, reference_ranges)) = timed_tokens(&words, lang)? else { return Ok(Vec::new()) };
    if heard.is_empty() || heard != timed_heard || reference.is_empty()
        || take_ranges.last().is_some_and(|range| !take.duration.is_finite() || range[1] > take.duration + 0.001)
    {
        return Ok(Vec::new());
    }
    let mut hints = Vec::new();
    let mut index = 0;
    let mut inserted = Vec::new();
    let mut runs = Vec::new();
    for op in qc::word_diff(&expected, &heard) {
        if op.op == "inserted" {
            inserted.push(index);
        } else if !inserted.is_empty() {
            runs.push(std::mem::take(&mut inserted));
        }
        if op.heard.is_some() { index += 1; }
    }
    if !inserted.is_empty() { runs.push(inserted); }
    for run in runs {
        let first = run[0];
        let end = run[run.len() - 1] + 1;
        let phrase = &heard[first..end];
        if phrase.iter().any(|word| expected.contains(word) || word.chars().any(|c| c.is_numeric()))
            || (phrase.len() == 1 && phrase[0].chars().count() < 8)
        {
            continue;
        }
        let matches: Vec<usize> = reference.windows(phrase.len()).enumerate()
            .filter_map(|(i, window)| (window == phrase).then_some(i)).collect();
        if matches.is_empty() { continue; }
        let exact = matches.len() == 1 && reference_revision == audio_revision;
        let mut hint = json!({ "block": block.id, "take": take.n, "kind": if exact { "possible" } else { "listen" } });
        if take.cut.is_none() {
            hint["take_range"] = json!([take_ranges[first][0], take_ranges[end - 1][1]]);
        }
        if exact {
            let start = matches[0];
            hint["reference"] = json!({ "name": take.voice, "revision": audio_revision,
                "range": [reference_ranges[start][0], reference_ranges[start + phrase.len() - 1][1]] });
        }
        hints.push(hint);
    }
    Ok(hints)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    fn words(text: &str) -> Vec<Word> {
        text.split_whitespace().enumerate().map(|(i, word)| Word {
            word: word.into(), start: i as f64 * 0.5, end: i as f64 * 0.5 + 0.4,
        }).collect()
    }

    fn paths(root: &std::path::Path) -> SpeechPaths {
        SpeechPaths { repo_root: root.into(), workspace: root.join("workspace"),
            voices_dir: root.join("voices"), models_root: root.join("models") }
    }

    fn take(revision: &str, script: &str, heard: &str) -> Take {
        let timed = words(heard).into_iter().map(|w| (w.word, w.start, w.end)).collect();
        let (normalized_script, normalized_heard) = qc::said_alike(script, heard, "en").unwrap();
        let mut check = qc::check(&normalized_script, &normalized_heard, "normal", "en");
        check.heard = heard.into();
        check.timed = timed;
        Take {
            n: 1, voice: "A".into(), duration: 20.0, spoken_text: Some(script.into()), spoken_lang: Some("en".into()),
            qc: Some(check), origin: Some(sp::TakeOrigin::Rendered {
                app_version: "1.0".into(), engine: "higgs".into(), model: "higgs:q8_0".into(),
                weights: sp::WeightOrigin::Unknown, manifest_revisions: Vec::new(),
                voice: sp::VoiceOrigin::Library { audio_revision: revision.into(), reference_revision: revision.into(),
                    source_revision: None, restrictions: sp::Restrictions::Unknown },
                language: Some("en".into()), direction_digest: None, engine_speed: None,
                rates: vec![1.0], rate_chars: Vec::new(), fit_stretch: 1.0,
            }), ..Default::default()
        }
    }

    #[test]
    fn annotated_insertions_do_not_change_the_general_verdict() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        let audio = p.voices_dir.join("A.wav");
        std::fs::write(&audio, b"synthetic recording").unwrap();
        let revision = crate::voices::audio_revision(&audio).unwrap();
        crate::voices::write_words(&p.voices_dir, "A", &words("quiet constantine forest" )).unwrap();
        let block = Block { id: "b".into(), ..Default::default() };
        let cases = [
            ("rare insertion", "hello world", "hello constantine world", true),
            ("dictionary word", "hello constantine world", "hello constantine world", false),
            ("number", "hello 12 world", "hello twelve world", false),
            ("substitution", "hello forest world", "hello constantine world", false),
            ("repetition", "hello constantine world", "hello constantine constantine world", false),
            ("noise", "hello world", "hello quiet world", false),
        ];
        let (mut tp, mut fp, mut fn_count, mut general_tp, mut general_fp, mut general_fn) = (0, 0, 0, 0, 0, 0);
        for (label, script, heard, truth) in cases {
            let take = take(&revision, script, heard);
            let before = take.qc.clone();
            let found = hints(&p, &block, &take).unwrap();
            let positive = !found.is_empty();
            let general_failure = !take.qc.as_ref().unwrap().ok();
            if positive && truth { tp += 1; }
            if positive && !truth { fp += 1; }
            if !positive && truth { fn_count += 1; }
            if general_failure && truth { general_tp += 1; }
            if general_failure && !truth { general_fp += 1; }
            if !general_failure && truth { general_fn += 1; }
            assert_eq!(positive, truth, "{label}");
            assert_eq!(take.qc, before, "{label}");
            if truth {
                assert_eq!(found[0]["kind"], "possible");
                assert_eq!(found[0]["take_range"], json!([0.5, 0.9]));
                assert_eq!(found[0]["reference"]["range"], json!([0.5, 0.9]));
            }
        }
        assert_eq!((tp, fp, fn_count), (1, 0, 0));
        assert_eq!((general_tp, general_fp, general_fn), (0, 0, 1));
        let mut cut = take(&revision, "hello world", "hello constantine world");
        cut.cut = Some([0.2, 1.2]);
        assert!(hints(&p, &block, &cut).unwrap()[0].get("take_range").is_none());
        cut.qc.as_mut().unwrap().timed[1].1 = 0.0;
        assert!(hints(&p, &block, &cut).unwrap().is_empty());
        cut.qc.as_mut().unwrap().text_checked = false;
        assert!(hints(&p, &block, &cut).unwrap().is_empty());
        let mut empty = take(&revision, "hello world", "hello constantine world");
        empty.qc = None;
        assert!(hints(&p, &block, &empty).unwrap().is_empty());
        let mut shifted = take(&revision, "hello world", "hello constantine world");
        for (_, start, end) in &mut shifted.qc.as_mut().unwrap().timed {
            *start += 2.0;
            *end += 2.0;
        }
        assert_eq!(hints(&p, &block, &shifted).unwrap()[0]["take_range"], json!([2.5, 2.9]));
        if let Some(sp::TakeOrigin::Rendered { voice: sp::VoiceOrigin::Library { reference_revision, .. }, .. }) = &mut shifted.origin {
            *reference_revision = "different prepared reference".into();
        }
        let partial = hints(&p, &block, &shifted).unwrap();
        assert_eq!(partial[0]["kind"], "listen");
        assert!(partial[0].get("reference").is_none());
        crate::voices::write_words(&p.voices_dir, "A", &words("constantine quiet constantine")).unwrap();
        let ambiguous = hints(&p, &block, &take(&revision, "hello world", "hello constantine world")).unwrap();
        assert_eq!(ambiguous[0]["kind"], "listen");
        assert!(ambiguous[0].get("reference").is_none());
        std::fs::write(&audio, b"changed recording").unwrap();
        assert!(hints(&p, &block, &take(&revision, "hello world", "hello constantine world")).unwrap().is_empty());
    }

    #[test]
    fn approved_selected_take_keeps_its_light_and_still_gets_a_hint() {
        let root = tempfile::tempdir().unwrap();
        let p = paths(root.path());
        std::fs::create_dir_all(&p.voices_dir).unwrap();
        let audio = p.voices_dir.join("A.wav");
        std::fs::write(&audio, b"synthetic recording").unwrap();
        let revision = crate::voices::audio_revision(&audio).unwrap();
        crate::voices::write_words(&p.voices_dir, "A", &words("quiet constantine forest")).unwrap();
        let mut project = sp::from_lines("Book", "hello world", "Narrator");
        let block = &mut project.chapters[0].blocks[0];
        block.active = Some(1);
        block.review = "approved".into();
        block.approved_take = Some(1);
        let mut selected = take(&revision, "hello world", "hello constantine world");
        selected.qc.as_mut().unwrap().passed = false;
        block.takes.push(selected);
        let report = super::super::quality(&p, &project);
        assert_eq!(report["passed"], 1);
        assert_eq!(report["failed"], 0);
        assert_eq!(report["light"], "green");
        assert_eq!(report["reference_hints"][0]["kind"], "possible");
        assert_eq!(report["reference_hints"][0]["take"], 1);
    }

    #[tokio::test]
    async fn expected_revision_serves_checked_range_and_rejects_replacement() {
        let root = tempfile::tempdir().unwrap();
        let voices = root.path().join("voices");
        std::fs::create_dir_all(&voices).unwrap();
        let path = voices.join("A.wav");
        let original = b"synthetic voice recording";
        std::fs::write(&path, original).unwrap();
        let revision = crate::voices::audio_revision(&path).unwrap();
        let app = axum::Router::new().route("/voices/sample", axum::routing::get(
            move |request: Request<Body>| {
                let voices = voices.clone();
                async move { crate::voices::sample_response(&voices, request, crate::audio::media::slice_window).await }
            },
        ));
        let request = || Request::builder().uri(format!("/voices/sample?name=A&expected_revision={revision}"))
            .header(header::RANGE, "bytes=2-7").body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request()).await.unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()[header::CONTENT_RANGE].to_str().unwrap(), format!("bytes 2-7/{}", original.len()));
        std::fs::write(&path, b"replacement recording").unwrap();
        assert_eq!(&to_bytes(response.into_body(), 65536).await.unwrap()[..], &original[2..8]);
        let response = app.oneshot(request()).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
        assert!(!bytes.windows(b"replacement recording".len()).any(|w| w == b"replacement recording"));
    }
}
