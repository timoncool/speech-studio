//! A book project rebuilt from an edited source without losing what was voiced: each paragraph of the new text that
//! reads as a run of the project's blocks (the same letters, whatever markup, stress marks or ё were added, however
//! the director split it among speakers) keeps those blocks with their takes; any other paragraph becomes new blocks.

use std::collections::HashSet;
use std::ops::Range;

use crate::speech::project as sp;
use crate::speech::project::{Block, Chapter, SpeechProject};

/// What a rebuild keeps and changes.
#[derive(Debug, Default, PartialEq, serde::Serialize)]
pub struct Stats {
    /// Blocks kept as they were, takes and all.
    pub kept: usize,
    /// Blocks made from new or changed paragraphs.
    pub added: usize,
    /// Blocks whose text is gone from the book, and how many of them had takes.
    pub dropped: usize,
    pub dropped_voiced: usize,
}

/// One new chapter: its title and text.
pub struct NewChapter {
    pub title: String,
    pub text: String,
}

pub(super) fn validate_indices(count: usize, indices: impl IntoIterator<Item = usize>) -> Result<(), String> {
    let mut seen = HashSet::new();
    for index in indices {
        if index >= count || !seen.insert(index) {
            return Err("book-invalid-selection".into());
        }
    }
    if seen.is_empty() {
        return Err("book-invalid-selection".into());
    }
    Ok(())
}

fn key(text: &str) -> String {
    crate::speech::text::visible(text).chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).map(|c| if c == 'ё' { 'е' } else { c }).collect()
}

enum Search<'a> {
    Own(&'a Range<usize>),
    Moved(&'a [Range<usize>]),
}

fn run_for(
    want: &str,
    keys: &[String],
    used: &[bool],
    search: Search<'_>,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<Option<Range<usize>>, String> {
    if want.is_empty() {
        return Ok(None);
    }
    let chapters = match search {
        Search::Own(range) => std::slice::from_ref(range),
        Search::Moved(ranges) => ranges,
    };
    let mut candidate = None;
    for chapter in chapters {
        for start in chapter.clone() {
            if start % 1024 == 1023 {
                check()?;
            }
            if used[start] || keys[start].is_empty() || !want.starts_with(keys[start].as_str()) {
                continue;
            }
            let mut have = 0;
            for end in start..chapter.end {
                if used[end] || !want[have..].starts_with(keys[end].as_str()) {
                    break;
                }
                have += keys[end].len();
                if have == want.len() {
                    if matches!(search, Search::Own(_)) {
                        return Ok(Some(start..end + 1));
                    }
                    // Even overlapping starts in the same chapter are distinct possible recordings.
                    if candidate.is_some() {
                        return Ok(None);
                    }
                    candidate = Some(start..end + 1);
                    break;
                }
            }
        }
    }
    Ok(candidate)
}

/// The project with its chapters made anew from `chapters`, the blocks of unchanged paragraphs kept. A chapter keeps
/// its id when the old project has one of the same title, or an untitled one at the same place. `lines` puts direct speech of new paragraphs under its own
/// speaker, as at import.
pub fn rebuild(old: &SpeechProject, chapters: &[NewChapter], narrator: &str, lines: Option<&str>) -> (SpeechProject, Stats) {
    rebuild_with_cancel(old, chapters, narrator, lines, &|| Ok(())).expect("the rebuild without cancellation cannot be cancelled")
}

pub(super) fn rebuild_with_cancel(
    old: &SpeechProject,
    chapters: &[NewChapter],
    narrator: &str,
    lines: Option<&str>,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<(SpeechProject, Stats), String> {
    rebuild_with_cancel_limit(old, chapters, narrator, lines, None, check).map(|(project, stats, _)| (project, stats))
}

pub(super) fn rebuild_with_cancel_limit(
    old: &SpeechProject,
    chapters: &[NewChapter],
    narrator: &str,
    lines: Option<&str>,
    block_chars: Option<usize>,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<(SpeechProject, Stats, Option<sp::BlockCharsSummary>), String> {
    check()?;
    let mut out = old.clone();
    let mut blocks = Vec::new();
    let mut keys = Vec::new();
    let mut ranges = Vec::with_capacity(old.chapters.len());
    for chapter in std::mem::take(&mut out.chapters) {
        check()?;
        let start = blocks.len();
        keys.extend(chapter.blocks.iter().map(|b| key(&b.text)));
        blocks.extend(chapter.blocks);
        ranges.push(start..blocks.len());
    }
    let mut used = vec![false; blocks.len()];
    let mut taken = HashSet::new();
    let mut plans = Vec::with_capacity(chapters.len());
    // Reserve every chapter's own runs before an earlier insertion can claim a later chapter's text.
    for (n, chapter) in chapters.iter().enumerate() {
        check()?;
        let source = old.chapters.iter().enumerate().find(|(i, c)| {
            c.title == chapter.title && (!c.title.is_empty() || *i == n) && !taken.contains(c.id.as_str())
        });
        let id = match source {
            Some((_, c)) => {
                taken.insert(c.id.as_str());
                c.id.clone()
            }
            None => sp::new_id(),
        };
        let mut paragraphs = Vec::new();
        for para in chapter.text.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
            check()?;
            let want = key(para);
            let reserved = match source {
                Some((i, _)) => run_for(&want, &keys, &used, Search::Own(&ranges[i]), check)?,
                None => None,
            };
            if let Some(run) = &reserved {
                used[run.clone()].fill(true);
            }
            paragraphs.push((para, want, reserved));
        }
        plans.push((id, &chapter.title, paragraphs));
    }

    let mut stats = Stats::default();
    let mut block_summary = block_chars.map(sp::BlockCharsSummary::new);
    for (id, title, paragraphs) in plans {
        check()?;
        let mut made: Vec<Block> = Vec::new();
        for (para, want, reserved) in paragraphs {
            check()?;
            if want.is_empty() {
                if let Some(prev) = made.last_mut() {
                    prev.pause_ms = Some(prev.pause_ms.unwrap_or(0).max(sp::SCENE_BREAK_MS));
                }
                continue;
            }
            let matched = match reserved {
                Some(run) => Some(run),
                None => run_for(&want, &keys, &used, Search::Moved(&ranges), check)?,
            };
            if let Some(run) = matched {
                used[run.clone()].fill(true);
                stats.kept += run.len();
                made.extend(run.map(|i| std::mem::take(&mut blocks[i])));
            } else {
                let fresh = sp::blocks_of_with_limit_and_check(
                    para,
                    narrator,
                    lines,
                    block_chars.unwrap_or(sp::BLOCK_CHARS),
                    check,
                )?;
                if let Some(summary) = block_summary.as_mut() {
                    for block in &fresh {
                        summary.include(&block.text);
                    }
                }
                stats.added += fresh.len();
                made.extend(fresh);
            }
        }
        out.chapters.push(Chapter { id, title: title.clone(), blocks: made });
    }
    for b in blocks.iter().zip(&used).filter(|(_, u)| !**u).map(|(b, _)| b) {
        stats.dropped += 1;
        if !b.takes.is_empty() {
            stats.dropped_voiced += 1;
        }
    }
    check()?;
    Ok((out, stats, block_summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(speaker: &str, text: &str, takes: usize) -> Block {
        let mut b = Block { id: sp::new_id(), speaker: speaker.into(), text: text.into(), ..Default::default() };
        b.takes = (1..=takes as u32).map(|n| sp::Take { n, ..Default::default() }).collect();
        b
    }

    #[test]
    fn unchanged_paragraphs_keep_their_voiced_blocks_however_they_were_split() {
        let mut old = SpeechProject::default();
        let anna = block("Анна", "<|emotion:anger|>Ты опять опоздал,", 2);
        let said = block("Рассказчик", "— сказала Анна.", 1);
        let morning = block("Рассказчик", "Утро было т+ихим.", 1);
        let gone = block("Рассказчик", "Этого абзаца больше нет.", 1);
        old.chapters.push(Chapter { id: "c1".into(), title: "Глава 1".into(), blocks: vec![morning.clone(), anna.clone(), said.clone(), gone] });
        let text = "Утро было тихим.\n\n— Ты опять опоздал, — сказала Анна.\n\nНовый абзац.".to_string();
        let (new, stats) = rebuild(&old, &[NewChapter { title: "Глава 1".into(), text }], "Рассказчик", None);
        assert_eq!(stats, Stats { kept: 3, added: 1, dropped: 1, dropped_voiced: 1 });
        let ids: Vec<&str> = new.chapters[0].blocks.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(&ids[..3], &[morning.id.as_str(), anna.id.as_str(), said.id.as_str()]);
        assert_eq!(new.chapters[0].id, "c1");
        assert_eq!(new.chapters[0].blocks[1].takes.len(), 2);
        assert_eq!(new.chapters[0].blocks[3].text, "Новый абзац.");
    }

    #[test]
    fn a_changed_word_makes_the_paragraph_new() {
        let mut old = SpeechProject::default();
        old.chapters.push(Chapter { id: "c".into(), title: String::new(), blocks: vec![block("Рассказчик", "Утро было тихим.", 1)] });
        let (new, stats) = rebuild(&old, &[NewChapter { title: String::new(), text: "Утро было ясным.".into() }], "Рассказчик", None);
        assert_eq!(stats, Stats { kept: 0, added: 1, dropped: 1, dropped_voiced: 1 });
        assert_eq!(new.chapters[0].id, "c", "an untitled chapter keeps its id by place");
    }

    #[test]
    fn reordered_chapters_keep_their_own_approved_recordings_and_timing() {
        let mut old = SpeechProject::default();
        old.settings.timeline = true;
        old.book = Some(sp::BookMeta { title: "Книга".into(), ..Default::default() });
        old.cast.insert("Анна".into(), "Голос".into());
        for (title, speaker, file, start) in [("А", "Анна", "a.wav", 1.0), ("Б", "Борис", "b.wav", 9.0)] {
            let mut line = block(speaker, "<|emotion:anger|>Всё т+ихо.", 2);
            line.takes[1].file = file.into();
            line.active = Some(2);
            line.pinned = Some(1);
            line.review = "approved".into();
            line.own_ref = Some(sp::OwnRef { file: format!("ref-{file}"), ..Default::default() });
            line.start = Some(start);
            line.end = Some(start + 1.0);
            old.chapters.push(Chapter { id: title.into(), title: title.into(), blocks: vec![line] });
        }
        let chapters = ["Б", "А"].map(|title| NewChapter { title: title.into(), text: "Все тихо!".into() });
        let before = old.clone();
        let (new, stats) = rebuild(&old, &chapters, "Р", None);
        let mut expected = before.clone();
        expected.chapters.swap(0, 1);
        assert_eq!(new, expected);
        assert_eq!(stats, Stats { kept: 2, added: 0, dropped: 0, dropped_voiced: 0 });
        assert_eq!(rebuild_with_cancel(&old, &chapters, "Р", None, &|| Ok(())).unwrap(), (new, stats));
        assert_eq!(old, before);
    }

    #[test]
    fn insertion_cannot_claim_a_later_chapters_split_paragraph_or_reuse_its_id() {
        let mut old = SpeechProject::default();
        let lines = vec![block("Анна", "Уже пора,", 1), block("Р", "сказала она.", 2)];
        old.chapters.push(Chapter { id: "a".into(), title: "А".into(), blocks: lines });
        let chapters = ["Новая", "А", "А"].map(|title| NewChapter { title: title.into(), text: "Уже пора, сказала она.".into() });
        let (new, stats) = rebuild(&old, &chapters, "Р", None);
        assert_eq!(stats, Stats { kept: 2, added: 2, dropped: 0, dropped_voiced: 0 });
        assert_eq!(new.chapters[1], old.chapters[0]);
        assert_eq!(new.chapters.iter().map(|c| &c.id).collect::<HashSet<_>>().len(), 3);
        assert_eq!(new.blocks().map(|b| &b.id).collect::<HashSet<_>>().len(), 4);
        for i in [0, 2] {
            assert!(new.chapters[i].blocks[0].takes.is_empty());
        }
    }

    #[test]
    fn repeated_paragraphs_keep_order_and_a_scene_break_stays_in_its_chapter() {
        let mut old = SpeechProject::default();
        let first = block("Анна", "Да.", 1);
        let second = block("Борис", "Да.", 2);
        old.chapters.push(Chapter {
            id: "one".into(), title: String::new(),
            blocks: vec![first.clone(), block("Р", "Удалено.", 0), second.clone(), block("Р", "Было тихо.", 2)],
        });
        let chapters = [
            NewChapter { title: String::new(), text: "Да.\n\n* * *\n\nДа.\n\nДа.".into() },
            NewChapter { title: "Финал".into(), text: "* * *\n\nБыло шумно.".into() },
        ];
        let (new, stats) = rebuild(&old, &chapters, "Р", None);
        assert_eq!(stats, Stats { kept: 2, added: 2, dropped: 2, dropped_voiced: 1 });
        assert_eq!(new.chapters[0].id, "one");
        let made = &new.chapters[0].blocks;
        assert_eq!(made[0], Block { pause_ms: Some(sp::SCENE_BREAK_MS), ..first });
        assert_eq!(made[1], second);
        assert_eq!(made[2].pause_ms, None);
        assert!(made[2].takes.is_empty());
        assert!(new.chapters[1].blocks[0].takes.is_empty());
    }

    #[test]
    fn only_the_owning_chapter_can_take_repeated_approved_lines_in_order() {
        let mut old = SpeechProject::default();
        let mut lines = Vec::new();
        for (speaker, file, start) in [("Анна", "anna.wav", 1.0), ("Борис", "boris.wav", 7.0)] {
            let mut line = block(speaker, "Всё т+ихо.", 1);
            line.takes[0].file = file.into();
            line.active = Some(1);
            line.pinned = Some(1);
            line.review = "approved".into();
            line.start = Some(start);
            line.end = Some(start + 1.0);
            lines.push(line);
        }
        old.chapters.push(Chapter { id: "a".into(), title: "А".into(), blocks: lines });
        let before = old.clone();
        let chapters = [
            NewChapter { title: "Б".into(), text: "Все тихо!".into() },
            NewChapter { title: "А".into(), text: "Все тихо!\n\nВсё тихо.".into() },
        ];
        for count in [1, 2] {
            let selected = &chapters[..count];
            let kept = if count == 1 { 0 } else { 2 };
            let expected = Stats { kept, added: 1, dropped: 2 - kept, dropped_voiced: 2 - kept };
            for (new, stats) in [
                rebuild(&old, selected, "Р", None),
                rebuild_with_cancel(&old, selected, "Р", None, &|| Ok(())).unwrap(),
            ] {
                assert_eq!(stats, expected);
                let fresh = &new.chapters[0].blocks[0];
                assert!(old.blocks().all(|line| line.id != fresh.id));
                assert_eq!(fresh.speaker, "Р");
                assert_ne!(fresh.review, "approved");
                assert!(fresh.takes.is_empty());
                assert_eq!((fresh.active, fresh.pinned, fresh.start, fresh.end), (None, None, None, None));
                if count == 2 {
                    assert_eq!(new.chapters[1], before.chapters[0]);
                }
                assert_eq!(old, before);
            }
        }
    }

    #[test]
    fn overlapping_split_runs_are_not_a_unique_move() {
        let mut old = SpeechProject::default();
        old.chapters.push(Chapter {
            id: "a".into(), title: "А".into(),
            blocks: ["Анна", "Борис", "Вера"].map(|speaker| block(speaker, "Да", 1)).to_vec(),
        });
        let chapters = [NewChapter { title: "Б".into(), text: "Да, да.".into() }];
        let (new, stats) = rebuild(&old, &chapters, "Р", None);
        assert_eq!(stats, Stats { kept: 0, added: 1, dropped: 3, dropped_voiced: 3 });
        assert!(new.chapters[0].blocks[0].takes.is_empty());
    }

    #[test]
    fn moved_runs_must_have_one_source_and_cannot_span_chapters() {
        let mut old = SpeechProject::default();
        let moved = vec![block("Анна", "До завтра,", 1), block("Р", "сказала она.", 2)];
        let mut first = moved.clone();
        first.extend([block("Анна", "Да.", 1), block("Р", "Конец.", 1)]);
        old.chapters.push(Chapter { id: "a".into(), title: "А".into(), blocks: first });
        old.chapters.push(Chapter { id: "b".into(), title: "Б".into(), blocks: vec![block("Р", "Начало.", 1), block("Борис", "Да.", 1)] });
        let chapters = [NewChapter { title: "В".into(), text: "Конец. Начало.\n\nДо завтра, сказала она.\n\nДа.".into() }];
        let (new, stats) = rebuild(&old, &chapters, "Р", None);
        assert_eq!(stats, Stats { kept: 2, added: 2, dropped: 4, dropped_voiced: 4 });
        let made = &new.chapters[0].blocks;
        assert_eq!(&made[1..3], moved.as_slice());
        assert!(made[0].takes.is_empty());
        assert!(made[3].takes.is_empty());
    }

    #[test]
    fn fresh_multiline_dialogue_uses_the_importers_roles_repetitions_and_pauses() {
        let mut old = SpeechProject::default();
        old.chapters.push(Chapter { id: "a".into(), title: "А".into(), blocks: vec![block("Анна", "Да.", 1)] });
        let text = "Анна: Да.\nАнна: Да.\n[Борис] Идём.\n* * *\nСолнце взошло.";
        let chapters = [NewChapter { title: "А".into(), text: text.into() }];
        let expected = sp::blocks_of(text, "Р", Some("Реплики"));
        let (new, stats) = rebuild(&old, &chapters, "Р", Some("Реплики"));
        assert_eq!(stats, Stats { kept: 0, added: 4, dropped: 1, dropped_voiced: 1 });
        for (actual, imported) in new.blocks().zip(&expected) {
            assert_eq!((&actual.speaker, &actual.text, actual.pause_ms), (&imported.speaker, &imported.text, imported.pause_ms));
            assert_ne!(actual.id, old.chapters[0].blocks[0].id);
            assert!(actual.takes.is_empty());
        }
        let made = &new.chapters[0].blocks;
        assert_eq!(made[0].text, "Да.");
        assert_eq!(made[1].text, "Да.");
        assert_ne!(made[0].id, made[1].id);
        assert_eq!(made[2].pause_ms, Some(sp::SCENE_BREAK_MS));
    }

    #[test]
    fn cancellation_during_reservation_or_build_leaves_the_source_untouched() {
        use std::cell::Cell;

        let mut old = SpeechProject::default();
        old.chapters.push(Chapter { id: "a".into(), title: "А".into(), blocks: vec![block("Анна", "Да.", 1)] });
        let before = old.clone();
        let chapters = [NewChapter { title: "А".into(), text: "Да.\n\n".repeat(12) }];
        let checks = Cell::new(0);
        rebuild_with_cancel(&old, &chapters, "Р", None, &|| {
            checks.set(checks.get() + 1);
            Ok(())
        }).unwrap();
        assert!(checks.get() >= 2 * (12 + 1));
        for stop in [6, checks.get() - 4] {
            let calls = Cell::new(0);
            let result = rebuild_with_cancel(&old, &chapters, "Р", None, &|| {
                calls.set(calls.get() + 1);
                if calls.get() == stop { Err("cancelled".into()) } else { Ok(()) }
            });
            assert_eq!(result.unwrap_err(), "cancelled");
            assert_eq!(calls.get(), stop);
            assert_eq!(old, before);
        }
    }

    #[test]
    fn chapter_selection_must_be_a_nonempty_subset_in_any_order() {
        assert_eq!(validate_indices(2, [1, 0]), Ok(()));
        assert_eq!(validate_indices(2, [1]), Ok(()));
        for indices in [vec![], vec![0, 0], vec![0, 2]] {
            assert_eq!(validate_indices(2, indices), Err("book-invalid-selection".into()));
        }
    }

    #[test]
    fn reordered_identical_chapters_keep_takes_without_recounting_their_old_lengths() {
        let mut old = SpeechProject::default();
        for (id, file) in [("a", "a.wav"), ("b", "b.wav")] {
            let mut line = block("Анна", "Одинаковый длинный абзац.", 1);
            line.takes[0].file = file.into();
            line.active = Some(1);
            old.chapters.push(Chapter { id: id.into(), title: id.to_uppercase(), blocks: vec![line] });
        }
        let chapters = ["B", "A"].map(|title| NewChapter { title: title.into(), text: "Одинаковый длинный абзац.".into() });
        let (new, stats, summary) = rebuild_with_cancel_limit(&old, &chapters, "Р", None, Some(3), &|| Ok(())).unwrap();
        assert_eq!(stats, Stats { kept: 2, added: 0, dropped: 0, dropped_voiced: 0 });
        assert_eq!(new.chapters[0].blocks[0].takes[0].file, "b.wav");
        assert_eq!(new.chapters[1].blocks[0].takes[0].file, "a.wav");
        assert_eq!(summary, Some(sp::BlockCharsSummary { limit: 3, max: 0, over: 0 }));
    }

    #[test]
    fn the_new_paragraph_limit_uses_the_original_check_and_never_touches_kept_blocks() {
        use std::cell::Cell;

        let kept = block("Р", "Старый абзац который длиннее цели.", 1);
        let mut old = SpeechProject::default();
        old.chapters.push(Chapter { id: "a".into(), title: "А".into(), blocks: vec![kept.clone()] });
        let before = old.clone();
        let text = format!("{}\n\nПервый второй третий четвёртый пятый.", kept.text);
        let chapters = [NewChapter { title: "А".into(), text }];

        let calls = Cell::new(0);
        let (new, stats, summary) = rebuild_with_cancel_limit(&old, &chapters, "Р", None, Some(12), &|| {
            calls.set(calls.get() + 1);
            Ok(())
        }).unwrap();
        let total = calls.get();
        assert!(total > 12);
        assert_eq!(stats.kept, 1);
        assert!(stats.added > 1);
        assert_eq!(stats.dropped + stats.dropped_voiced, 0);
        assert_eq!(new.chapters[0].blocks[0], kept);
        assert!(kept.text.chars().count() > 12);
        let fresh = &new.chapters[0].blocks[1..];
        assert!(fresh.iter().all(|block| block.text.chars().count() <= 12));
        let summary = summary.unwrap();
        assert_eq!(summary, sp::block_chars_summary(fresh.iter(), 12), "kept blocks do not count toward the summary");

        let stop = total - 5;
        let cancelled = Cell::new(0);
        let result = rebuild_with_cancel_limit(&old, &chapters, "Р", None, Some(12), &|| {
            cancelled.set(cancelled.get() + 1);
            if cancelled.get() == stop { Err("cancelled".into()) } else { Ok(()) }
        });
        assert_eq!(result.unwrap_err(), "cancelled");
        assert_eq!(cancelled.get(), stop);
        assert_eq!(old, before);
    }
}
