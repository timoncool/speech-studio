//! A book project rebuilt from an edited source without losing what was voiced: each paragraph of the new text that
//! reads as a run of the project's blocks (the same letters, whatever markup, stress marks or ё were added, however
//! the director split it among speakers) keeps those blocks with their takes; any other paragraph becomes new blocks.

use std::collections::HashSet;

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

fn key(text: &str) -> String {
    crate::speech::text::visible(text)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .map(|c| if c == 'ё' { 'е' } else { c })
        .collect()
}

/// Finds a matching contiguous run within the supplied block-index bounds.

fn run_for(
    want: &str,
    keys: &[String],
    used: &[bool],
    bounds: (usize, usize),
) -> Option<(usize, usize)> {
    if want.is_empty() {
        return None;
    }
    let (first, last) = bounds;
    for start in first..last {
        if used[start] || keys[start].is_empty() || !want.starts_with(keys[start].as_str()) {
            continue;
        }
        let mut have = 0;
        for end in start..last {
            if used[end] {
                break;
            }
            if !want[have..].starts_with(keys[end].as_str()) {
                break;
            }
            have += keys[end].len();
            if have == want.len() {
                return Some((start, end + 1));
            }
        }
    }
    None
}

/// The project with its chapters made anew from `chapters`, keeping unchanged blocks and reserving local matches before cross-chapter moves.
pub fn rebuild_with_cancel(
    old: &SpeechProject,
    chapters: &[NewChapter],
    narrator: &str,
    lines: Option<&str>,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<(SpeechProject, Stats), String> {
    let blocks: Vec<&Block> = old.blocks().collect();
    let keys: Vec<String> = blocks.iter().map(|b| key(&b.text)).collect();
    let mut offset = 0;
    let chapter_ranges: Vec<(String, usize, usize)> = old
        .chapters
        .iter()
        .map(|chapter| {
            let start = offset;
            offset += chapter.blocks.len();
            (chapter.id.clone(), start, offset)
        })
        .collect();

    let mut titles_taken: HashSet<String> = HashSet::new();
    let chapter_ids: Vec<String> = chapters
        .iter()
        .enumerate()
        .map(|(n, chapter)| {
            let free = |old: &&Chapter| !titles_taken.contains(&old.id);
            let id = old
                .chapters
                .iter()
                .filter(free)
                .find(|old| !old.title.is_empty() && old.title == chapter.title)
                .or_else(|| {
                    old.chapters
                        .get(n)
                        .filter(|old| old.title.is_empty() && chapter.title.is_empty())
                        .filter(free)
                })
                .map(|old| old.id.clone())
                .unwrap_or_else(sp::new_id);
            titles_taken.insert(id.clone());
            id
        })
        .collect();
    let preferred_ranges: Vec<Option<(usize, usize)>> = chapter_ids
        .iter()
        .map(|id| {
            chapter_ranges
                .iter()
                .find(|(chapter_id, _, _)| chapter_id == id)
                .map(|(_, start, end)| (*start, *end))
        })
        .collect();
    let paragraphs: Vec<Vec<&str>> = chapters
        .iter()
        .map(|chapter| {
            chapter
                .text
                .split("\n\n")
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect()
        })
        .collect();

    let mut used = vec![false; blocks.len()];
    let mut local_matches: Vec<Vec<Option<(usize, usize)>>> = paragraphs
        .iter()
        .map(|items| vec![None; items.len()])
        .collect();
    for (chapter_index, items) in paragraphs.iter().enumerate() {
        let Some(bounds) = preferred_ranges[chapter_index] else {
            continue;
        };
        for (paragraph_index, para) in items.iter().enumerate() {
            check()?;
            if let Some((start, end)) = run_for(&key(para), &keys, &used, bounds) {
                for matched in &mut used[start..end] {
                    *matched = true;
                }
                local_matches[chapter_index][paragraph_index] = Some((start, end));
            }
        }
    }

    let mut stats = Stats::default();
    let mut out = old.clone();
    out.chapters = chapters
        .iter()
        .enumerate()
        .map(|(chapter_index, chapter)| {
            let mut made = Vec::new();
            for (paragraph_index, para) in paragraphs[chapter_index].iter().enumerate() {
                check()?;
                let matched = local_matches[chapter_index][paragraph_index]
                    .or_else(|| run_for(&key(para), &keys, &used, (0, keys.len())));
                match matched {
                    Some((start, end)) => {
                        for i in start..end {
                            used[i] = true;
                            made.push(blocks[i].clone());
                        }
                        stats.kept += end - start;
                    }
                    None if sp::says_nothing(para) => {
                        if let Some(prev) = made.last_mut() {
                            prev.pause_ms =
                                Some(prev.pause_ms.unwrap_or(0).max(sp::SCENE_BREAK_MS));
                        }
                    }
                    None => {
                        let fresh = sp::blocks_of(para, narrator, lines);
                        stats.added += fresh.len();
                        made.extend(fresh);
                    }
                }
            }
            Ok(Chapter {
                id: chapter_ids[chapter_index].clone(),
                title: chapter.title.clone(),
                blocks: made,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    check()?;
    for b in blocks
        .iter()
        .zip(&used)
        .filter(|(_, used)| !**used)
        .map(|(b, _)| b)
    {
        stats.dropped += 1;
        if !b.takes.is_empty() {
            stats.dropped_voiced += 1;
        }
    }
    Ok((out, stats))
}

#[cfg(test)]
pub fn rebuild(
    old: &SpeechProject,
    chapters: &[NewChapter],
    narrator: &str,
    lines: Option<&str>,
) -> (SpeechProject, Stats) {
    rebuild_with_cancel(old, chapters, narrator, lines, &|| Ok(()))
        .expect("infallible test callback")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(speaker: &str, text: &str, takes: usize) -> Block {
        let mut b = Block {
            id: sp::new_id(),
            speaker: speaker.into(),
            text: text.into(),
            ..Default::default()
        };
        b.takes = (1..=takes as u32)
            .map(|n| sp::Take {
                n,
                ..Default::default()
            })
            .collect();
        b
    }

    #[test]
    fn unchanged_paragraphs_keep_their_voiced_blocks_however_they_were_split() {
        let mut old = SpeechProject::default();
        let anna = block("Анна", "<|emotion:anger|>Ты опять опоздал,", 2);
        let said = block("Рассказчик", "— сказала Анна.", 1);
        let morning = block("Рассказчик", "Утро было т+ихим.", 1);
        let gone = block("Рассказчик", "Этого абзаца больше нет.", 1);
        old.chapters.push(Chapter {
            id: "c1".into(),
            title: "Глава 1".into(),
            blocks: vec![morning.clone(), anna.clone(), said.clone(), gone],
        });
        let text =
            "Утро было тихим.\n\n— Ты опять опоздал, — сказала Анна.\n\nНовый абзац.".to_string();
        let (new, stats) = rebuild(
            &old,
            &[NewChapter {
                title: "Глава 1".into(),
                text,
            }],
            "Рассказчик",
            None,
        );
        assert_eq!(
            stats,
            Stats {
                kept: 3,
                added: 1,
                dropped: 1,
                dropped_voiced: 1
            }
        );
        let ids: Vec<&str> = new.chapters[0]
            .blocks
            .iter()
            .map(|b| b.id.as_str())
            .collect();
        assert_eq!(
            &ids[..3],
            &[morning.id.as_str(), anna.id.as_str(), said.id.as_str()]
        );
        assert_eq!(new.chapters[0].id, "c1");
        assert_eq!(new.chapters[0].blocks[1].takes.len(), 2);
        assert_eq!(new.chapters[0].blocks[3].text, "Новый абзац.");
    }

    #[test]
    fn a_changed_word_makes_the_paragraph_new() {
        let mut old = SpeechProject::default();
        old.chapters.push(Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![block("Рассказчик", "Утро было тихим.", 1)],
        });
        let (new, stats) = rebuild(
            &old,
            &[NewChapter {
                title: String::new(),
                text: "Утро было ясным.".into(),
            }],
            "Рассказчик",
            None,
        );
        assert_eq!(
            stats,
            Stats {
                kept: 0,
                added: 1,
                dropped: 1,
                dropped_voiced: 1
            }
        );
        assert_eq!(
            new.chapters[0].id, "c",
            "an untitled chapter keeps its id by place"
        );
    }

    #[test]
    fn repeated_paragraphs_keep_their_chapter_blocks_when_chapters_are_reordered() {
        let mut old = SpeechProject::default();
        let mut first = block("Рассказчик", "Одинаковый абзац.", 1);
        first.pause_ms = Some(700);
        let mut second = block("Рассказчик", "Одинаковый абзац.", 1);
        second.pause_ms = Some(1200);
        old.chapters = vec![
            Chapter {
                id: "c1".into(),
                title: "Глава 1".into(),
                blocks: vec![first.clone()],
            },
            Chapter {
                id: "c2".into(),
                title: "Глава 2".into(),
                blocks: vec![second.clone()],
            },
        ];

        let (new, stats) = rebuild(
            &old,
            &[
                NewChapter {
                    title: "Глава 2".into(),
                    text: "Одинаковый абзац.".into(),
                },
                NewChapter {
                    title: "Глава 1".into(),
                    text: "Одинаковый абзац.".into(),
                },
            ],
            "Рассказчик",
            None,
        );

        assert_eq!(
            stats,
            Stats {
                kept: 2,
                added: 0,
                dropped: 0,
                dropped_voiced: 0
            }
        );
        assert_eq!(new.chapters[0].id, "c2");
        assert_eq!(new.chapters[0].blocks[0].id, second.id);
        assert_eq!(new.chapters[0].blocks[0].pause_ms, Some(1200));
        assert_eq!(new.chapters[1].id, "c1");
        assert_eq!(new.chapters[1].blocks[0].id, first.id);
        assert_eq!(new.chapters[1].blocks[0].pause_ms, Some(700));
    }

    #[test]
    fn an_earlier_new_chapter_cannot_steal_a_retained_chapters_duplicate() {
        let mut old = SpeechProject::default();
        let mut original = block("Рассказчик", "Повторяющийся абзац.", 1);
        original.pause_ms = Some(900);
        old.chapters.push(Chapter {
            id: "stable".into(),
            title: "Глава".into(),
            blocks: vec![original.clone()],
        });

        let (new, stats) = rebuild(
            &old,
            &[
                NewChapter {
                    title: "Вступление".into(),
                    text: "Повторяющийся абзац.".into(),
                },
                NewChapter {
                    title: "Глава".into(),
                    text: "Повторяющийся абзац.".into(),
                },
            ],
            "Рассказчик",
            None,
        );

        assert_eq!(
            stats,
            Stats {
                kept: 1,
                added: 1,
                dropped: 0,
                dropped_voiced: 0
            }
        );
        assert_eq!(new.chapters[1].id, "stable");
        assert_eq!(new.chapters[1].blocks[0].id, original.id);
        assert_eq!(new.chapters[1].blocks[0].pause_ms, Some(900));
        assert_ne!(new.chapters[0].blocks[0].id, original.id);
    }

    #[test]
    fn rebuild_can_stop_between_paragraphs() {
        let mut old = SpeechProject::default();
        old.chapters.push(Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![block("Рассказчик", "Первый абзац.", 1)],
        });
        let calls = std::cell::Cell::new(0);
        let result = rebuild_with_cancel(
            &old,
            &[NewChapter {
                title: String::new(),
                text: "Первый абзац.\n\nВторой абзац.".into(),
            }],
            "Рассказчик",
            None,
            &|| {
                calls.set(calls.get() + 1);
                if calls.get() == 2 {
                    Err("cancelled".into())
                } else {
                    Ok(())
                }
            },
        );
        assert!(matches!(result, Err(error) if error == "cancelled"));
    }
}
