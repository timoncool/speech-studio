//! Подбор куска рефа для клона: окна по паузам между словами распознавания и концам предложений (у Parakeet слова
//! идут встык, и паузы в таймингах почти не видны), не длиннее лимита движка. У каждого —
//! длина, самая длинная пауза внутри, отношение сигнал/шум по кадрам 20 мс и доля клиппинга; лучший по оценке
//! первым, а причины, по которым кусок хуже, — коды для окна.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Word {
    pub word: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Candidate {
    #[serde(skip)]
    pub(super) selection: Option<(u32, Vec<Word>)>,
    pub start: f64,
    pub end: f64,
    pub duration: f64,
    pub max_pause: f64,
    pub snr_db: f64,
    pub clipping: f64,
    pub text: String,
    pub score: f64,
    pub issues: Vec<&'static str>,
}

const BOUNDARY_GAP: f64 = 0.15;
const LONG_PAUSE: f64 = 0.8;
const NOISY_SNR_DB: f64 = 20.0;
const CLIP_LEVEL: f32 = 0.995;
const CLIPPED_SHARE: f64 = 0.001;
const FRAME_SECS: f64 = 0.020;
pub(super) const TIME_EPS: f64 = 1e-9;
const CJK_ENDS: [char; 7] = ['。', '！', '？', '；', '：', '｡', '．'];

fn without_closers(text: &str) -> &str {
    text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c,
        '”' | '’' | '»' | '」' | '』' | '）' | '】' | '〉' | '》' | '〕' | '〗' | '｣' | '"'))
}

pub(super) fn cjk_timed_reference(words: &[Word]) -> bool {
    words.iter().any(|w| without_closers(&w.word).ends_with(CJK_ENDS))
}

pub(super) fn join_reference_words<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    let words: Vec<_> = words.into_iter().map(str::trim).filter(|w| !w.is_empty()).collect();
    words
        .chunk_by(|left, right| !(left.ends_with([',', '.', '!', '?', ':', ';']) && right.starts_with(char::is_alphabetic)))
        .map(|chunk| dub_asr::join_text(chunk.iter().copied()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn timed_words(words: &[Word], total: f64, reject_invalid: bool, eps: f64) -> Option<Vec<&Word>> {
    let mut sorted = Vec::new();
    for word in words.iter().filter(|w| !w.word.trim().is_empty()) {
        if word.start >= 0.0 && word.start < word.end.min(total) && word.end <= total + eps {
            sorted.push(word);
        } else if reject_invalid {
            return None;
        }
    }
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    Some(sorted)
}

pub(super) fn whole_words_in(words: &[Word], total: f64, start: f64, end: f64) -> Option<Vec<&Word>> {
    words_on_grid(words, total, start, end, 0.0)
}

pub(super) fn words_on_grid(words: &[Word], total: f64, start: f64, end: f64, tail: f64) -> Option<Vec<&Word>> {
    if !(total.is_finite() && 0.0 <= start && start < end && end <= total) {
        return None;
    }
    let eps = if cjk_timed_reference(words) { TIME_EPS } else { 0.0 };
    let mut inside = timed_words(words, total, true, eps)?;
    inside.retain(|w| w.start < end - eps && w.end > start + eps);
    let (last, preceding) = inside.split_last()?;
    if last.start < start - eps || last.end > end + tail + eps
        || preceding.iter().any(|w| w.start < start - eps || w.end > end + eps)
    {
        return None;
    }
    Some(inside)
}

fn frame_rms(samples: &[f32], sr: u32, start: f64, end: f64) -> Vec<f64> {
    let frame = ((sr as f64) * FRAME_SECS).max(1.0) as usize;
    let a = ((start.max(0.0) * sr as f64) as usize).min(samples.len());
    let b = ((end.max(0.0) * sr as f64) as usize).min(samples.len());
    samples[a..b].chunks(frame).filter(|c| c.len() == frame).map(|c| (c.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / c.len() as f64).sqrt()).collect()
}

fn percentile(mut v: Vec<f64>, p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

/// Сигнал/шум окна: громкие кадры речи (90-й перцентиль RMS) против тихих (10-й), в дБ.
fn snr_db(samples: &[f32], sr: u32, start: f64, end: f64) -> f64 {
    let rms = frame_rms(samples, sr, start, end);
    let loud = percentile(rms.clone(), 0.9);
    let quiet = percentile(rms, 0.1).max(1e-5);
    20.0 * (loud.max(1e-5) / quiet).log10()
}

fn clipping(samples: &[f32], sr: u32, start: f64, end: f64) -> f64 {
    let a = ((start.max(0.0) * sr as f64) as usize).min(samples.len());
    let b = ((end.max(0.0) * sr as f64) as usize).min(samples.len());
    if b <= a {
        return 0.0;
    }
    samples[a..b].iter().filter(|x| x.abs() >= CLIP_LEVEL).count() as f64 / (b - a) as f64
}

/// Для обычной речи лимит относится к словам, для CJK — ко всему куску вместе с тишиной.
pub fn candidates(words: &[Word], samples: &[f32], sr: u32, min_len: f64, max_len: f64, limit: usize) -> Vec<Candidate> {
    pick_candidates(words, samples, sr, min_len, max_len, limit, false, None)
}

pub(super) fn bounded_candidates(words: &[Word], samples: &[f32], sr: u32, min_len: f64, max_len: f64, limit: usize) -> Vec<Candidate> {
    pick_candidates(words, samples, sr, min_len, max_len, limit, true, None)
}

pub(super) fn pick_candidates(words: &[Word], samples: &[f32], sr: u32, min_len: f64, max_len: f64,
    limit: usize, bounded: bool, render_rate: Option<u32>) -> Vec<Candidate> {
    if words.is_empty() || samples.is_empty() || sr == 0 || limit == 0
        || !min_len.is_finite() || !max_len.is_finite() || min_len < 0.0 || max_len <= 0.0 || min_len > max_len
    {
        return Vec::new();
    }
    let total = samples.len() as f64 / sr as f64;
    let cjk = cjk_timed_reference(words);
    if cjk && samples.iter().any(|x| !x.is_finite()) {
        return Vec::new();
    }
    let eps = if cjk { TIME_EPS } else { 0.0 };
    let Some(words) = timed_words(words, total, cjk, eps) else { return Vec::new() };
    let n = words.len();
    // Короткая вложенная единица не завершает речь, начавшуюся раньше неё.
    let mut last_end = 0.0_f64;
    let mut terminal = false;
    let mut stops = Vec::with_capacity(n);
    let ends: Vec<_> = words.iter().map(|w| {
        let text = without_closers(&w.word);
        let stop = text.ends_with(CJK_ENDS) || text.ends_with(['.', '!', '?', '…', ';', ':']);
        terminal = (cjk && terminal && w.end <= last_end + eps)
            || (stop && w.end + eps >= last_end);
        stops.push(terminal);
        last_end = last_end.max(w.end.min(total));
        last_end
    }).collect();
    let gap_after = |j: usize| if j + 1 == n { total - ends[j] } else { words[j + 1].start - ends[j] };
    let boundary_after = |j: usize| {
        if j + 1 == n || words[j + 1].start + eps >= ends[j] + BOUNDARY_GAP {
            return true;
        }
        stops[j] && gap_after(j) >= -eps
    };
    let mut all = Vec::new();
    let boundaries: Vec<_> = (0..n).filter(|&j| boundary_after(j)).collect();
    for (index, &first) in boundaries.iter().enumerate() {
        let i = if index == 0 { 0 } else { boundaries[index - 1] + 1 };
        if ends[first] - words[i].start > max_len + eps {
            continue;
        }
        let gap_before = if i == 0 { words[i].start } else { gap_after(i - 1) };
        let lead = words[i].start - (gap_before.max(0.0) / 2.0).min(0.15);
        let upper = boundaries.partition_point(|&j| ends[j] - words[i].start <= max_len + eps);
        let best = boundaries[index..upper].iter().rev()
            .take_while(|&&j| ends[j] - words[i].start + eps >= min_len)
            .find_map(|&j| {
                let mut start = lead;
                let mut end = ends[j] + (gap_after(j).max(0.0) / 2.0).min(0.20);
                if bounded || cjk {
                    start = start.max((ends[j] - max_len).min(words[i].start));
                    if ends[j] - start > max_len {
                        start = start.next_up();
                    }
                    end = end.min((start + max_len).max(ends[j]));
                    if end - start > max_len {
                        end = end.next_down();
                    }
                }
                if cjk {
                    let rate = sr as f64;
                    let frames = ((ends[j] - eps) * rate).ceil() - ((words[i].start + eps) * rate).floor();
                    if frames / rate > max_len {
                        return None;
                    }
                }
                let Some(rate) = render_rate else { return Some((j, start, end, end - start, None)) };
                let previous = if i == 0 { 0.0 } else { ends[i - 1] };
                let next = if j + 1 == n { total } else { words[j + 1].start };
                let preceding = if j == i { 0.0 } else { ends[j - 1] };
                let (start, end, duration, source) = super::ref_selection::realizable(
                    samples, sr, rate, min_len..=max_len, start..end, previous..next,
                    words[i].start, preceding, words[j], j + 1 == n,
                )?;
                Some((j, start, end, duration, Some(source)))
            });
        let Some((j, start, end, duration, source)) = best else { continue };
        let max_pause = (i..j).map(gap_after).fold(0.0, f64::max);
        let (snr, clip) = if let Some(span) = source {
            let pcm = &samples[span];
            let length = pcm.len() as f64 / sr as f64;
            (snr_db(pcm, sr, 0.0, length), clipping(pcm, sr, 0.0, length))
        } else {
            (snr_db(samples, sr, start, end), clipping(samples, sr, start, end))
        };
        let mut issues = Vec::new();
        if max_pause >= LONG_PAUSE {
            issues.push("long_pause");
        }
        if snr < NOISY_SNR_DB {
            issues.push("noisy");
        }
        if clip >= CLIPPED_SHARE {
            issues.push("clipped");
        }
        if duration < max_len * 0.6 {
            issues.push("short");
        }
        let score = duration / max_len * 40.0 + snr.min(40.0) - max_pause * 10.0 - clip * 2000.0;
        let text = join_reference_words(words[i..=j].iter().map(|w| w.word.as_str()));
        let selection = render_rate.map(|rate| {
            let source_rate = if rate > 48_000 { rate } else { sr };
            (source_rate, words[i..=j].iter().copied().cloned().collect())
        });
        all.push(Candidate { selection, start, end, duration, max_pause, snr_db: snr, clipping: clip, text, score, issues });
    }
    all.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    let mut picked: Vec<Candidate> = Vec::new();
    for c in all {
        let overlaps = picked.iter().any(|p| {
            let common = (c.end.min(p.end) - c.start.max(p.start)).max(0.0);
            common > 0.5 * c.duration.min(p.duration)
        });
        if !overlaps {
            picked.push(c);
        }
        if picked.len() == limit {
            break;
        }
    }
    picked
}

/// Слова, попавшие в кусок, со временем от его начала: транскрипт обрезанного рефа совпадает с его звуком.
pub fn words_within(words: &[Word], start: f64, end: f64) -> Vec<Word> {
    words
        .iter()
        .filter(|w| w.start >= start - 0.05 && w.end <= end + 0.05)
        .map(|w| Word { word: w.word.clone(), start: (w.start - start).max(0.0), end: (w.end - start).max(0.0) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(word: &str, start: f64, end: f64) -> Word {
        Word { word: word.into(), start, end }
    }

    /// Речь (громкий синус) на словах и тихий шум между ними.
    fn audio(words: &[Word], total: f64, sr: u32, noise: f32) -> Vec<f32> {
        let mut x: Vec<f32> = (0..(total * sr as f64) as usize).map(|i| noise * ((i * 7919 % 13) as f32 / 13.0 - 0.5)).collect();
        for wd in words {
            for i in (wd.start * sr as f64) as usize..((wd.end * sr as f64) as usize).min(x.len()) {
                x[i] = 0.5 * (i as f32 * 0.07).sin();
            }
        }
        x
    }

    fn sentence(at: f64, n: usize) -> Vec<Word> {
        (0..n).map(|k| w(&format!("w{k}"), at + k as f64 * 0.5, at + k as f64 * 0.5 + 0.4)).collect()
    }

    #[test]
    fn windows_start_and_end_at_pauses_and_stay_within_the_limit() {
        let mut words = sentence(0.5, 10);
        words.extend(sentence(6.5, 10));
        words.extend(sentence(12.5, 10));
        let sr = 16_000;
        let x = audio(&words, 18.0, sr, 0.001);
        let c = candidates(&words, &x, sr, 4.0, 12.0, 5);
        assert!(!c.is_empty());
        for k in &c {
            assert!(k.duration <= 12.0 + 0.4, "{k:?}");
            assert!(k.issues.iter().all(|i| *i != "noisy"), "{k:?}");
        }
        assert!(c[0].duration > 9.0, "the best fills the limit: {:?}", c[0]);
        assert!(c[0].text.starts_with("w0"));
    }

    #[test]
    fn a_noisy_or_clipped_recording_says_so() {
        let words = sentence(0.5, 20);
        let sr = 16_000;
        let mut x = audio(&words, 11.0, sr, 0.3);
        for v in x.iter_mut().step_by(50) {
            *v = 1.0;
        }
        let c = candidates(&words, &x, sr, 4.0, 12.0, 3);
        assert!(c[0].issues.contains(&"noisy") && c[0].issues.contains(&"clipped"), "{:?}", c[0]);
    }

    #[test]
    fn a_long_pause_inside_is_marked_and_scored_lower() {
        let mut words = sentence(0.5, 6);
        words.extend(sentence(4.5, 6));
        let sr = 16_000;
        let x = audio(&words, 8.0, sr, 0.001);
        let c = candidates(&words, &x, sr, 3.0, 12.0, 3);
        let whole = c.iter().find(|k| k.duration > 6.0).expect("the window across the pause");
        assert!(whole.issues.contains(&"long_pause") && whole.max_pause > 1.0);
    }

    #[test]
    fn nothing_fits_when_the_speech_is_shorter_than_the_minimum() {
        let words = sentence(0.2, 3);
        let x = audio(&words, 2.0, 16_000, 0.001);
        assert!(candidates(&words, &x, 16_000, 4.0, 12.0, 3).is_empty());
        assert!(candidates(&[], &x, 16_000, 4.0, 12.0, 3).is_empty());
    }

    #[test]
    fn sentences_cut_the_windows_when_the_words_touch() {
        let mut words = Vec::new();
        let mut t = 0.16;
        for k in 0..40 {
            let text = if k % 8 == 7 { format!("w{k}.") } else { format!("w{k}") };
            words.push(w(&text, t, t + 0.32));
            t += 0.32;
        }
        let x = audio(&words, t + 0.3, 16_000, 0.001);
        let c = candidates(&words, &x, 16_000, 4.0, 12.0, 3);
        assert!(!c.is_empty());
        assert!(c[0].text.ends_with('.') && c[0].duration <= 12.4, "{:?}", c[0]);
    }

    #[test]
    fn mandarin_phrases_share_the_silence_at_the_sentence_boundary() {
        let words = [
            w("今天早上,", 0.40, 5.04),
            w("天气很好,", 5.12, 8.72),
            w("我们去公园。", 8.80, 11.84),
            w("公园里有很多人。", 11.92, 17.946125),
        ];
        let samples = audio(&words, 17.946125, 16_000, 0.001);
        assert_eq!(samples.len(), 287_138);
        let pieces = candidates(&words, &samples, 16_000, 4.8, 12.0, 5);
        assert_eq!(pieces.len(), 2);
        for (piece, (start, end, text)) in pieces.iter().zip([
            (0.25, 11.88, "今天早上, 天气很好, 我们去公园。"),
            (11.88, 17.946125, "公园里有很多人。"),
        ]) {
            assert!((piece.start - start).abs() < 1e-9 && (piece.end - end).abs() < 1e-9, "{piece:?}");
            assert_eq!(piece.text, text);
        }
    }

    #[test]
    fn touching_han_tokens_stay_together_until_the_quoted_stop() {
        let words = [w("好", 1.0, 1.5), w("「你", 0.0, 0.5), w("吗？」 ", 0.5, 1.0), w("啊。", 1.5, 2.0)];
        let pieces = candidates(&words, &[0.0; 2000], 1000, 1.0, 1.0, 2);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0].text, "「你吗？」");
        assert_eq!(pieces[1].text, "好啊。");
    }

    #[test]
    fn only_terminal_marks_or_a_real_pause_separate_timed_units() {
        let samples = [0.0; 2000];
        for mark in ['。', '！', '？', '；', '：', '｡', '．', '.', '!', '?', '…', ';', ':'] {
            let words = [w(&format!("甲{mark}」】 ” "), 0.0, 1.0), w("乙", 1.01, 2.0)];
            assert_eq!(cjk_timed_reference(&words), "。！？；：｡．".contains(mark));
            assert_eq!(candidates(&words, &samples, 1000, 0.5, 1.1, 2).len(), 2);
        }
        for text in ["甲,", "甲，", "甲、", "甲。乙", "甲?乙", "甲」"] {
            let mut words = [w(text, 0.0, 1.0), w("丙", 1.149, 2.0)];
            assert!(!cjk_timed_reference(&words));
            assert!(candidates(&words, &samples, 1000, 0.5, 1.1, 2).is_empty());
            words[1].start = 1.15;
            assert_eq!(candidates(&words, &samples, 1000, 0.5, 1.1, 2).len(), 2);
        }
    }

    #[test]
    fn reference_text_preserves_asr_spacing_and_ascii_separators() {
        for tokens in [["你", "好", "世界"], ["Hello", "there", "friend."], ["Привет,", "мой", "друг!"]] {
            assert_eq!(join_reference_words(tokens), dub_asr::join_text(tokens.into_iter()));
        }
        assert_eq!(join_reference_words(["你", "好", "，", "世", "界", "。"]), "你好，世界。");
        assert_eq!(join_reference_words(["甲,", "乙.", "丙!", "丁?", "戊:", "己;", "庚"]), "甲, 乙. 丙! 丁? 戊: 己; 庚");
    }

    #[test]
    fn neither_a_pause_nor_punctuation_can_cut_through_an_earlier_word() {
        let samples = [0.0; 4000];
        for words in [
            [w("甲", 0.0, 3.5), w("乙。", 0.5, 1.0), w("丙。", 2.0, 4.0)],
            [w("甲。", 0.0, 2.1), w("乙。", 0.5, 2.0), w("丙。", 2.0, 4.0)],
            [w("甲。", 0.0, 1.0), w("乙。", 0.0, 3.0), w("丙。", 2.0, 4.0)],
        ] {
            assert!(candidates(&words, &samples, 1000, 0.5, 2.0, 3).is_empty());
            assert!(whole_words_in(&words, 4.0, 2.0, 4.0).is_none());
            let whole = candidates(&words, &samples, 1000, 0.5, 4.0, 3);
            assert_eq!(whole.len(), 1);
            assert_eq!(whole[0].max_pause, 0.0);
        }
    }

    #[test]
    fn overlapping_units_keep_only_the_stop_at_the_outer_edge() {
        let samples = vec![0.2; 14 * 16_000];
        for (outer, inner, next, count) in [
            ("长句。」", "内句", 6.08, 2),
            ("长句", "内句。", 6.08, 0),
            ("长句", "内句。", 6.2, 2),
        ] {
            let words = [w(outer, 0.2, 6.0), w(inner, 1.0, 2.0), w("后句。", next, 13.5)];
            for pieces in [
                candidates(&words, &samples, 16_000, 4.8, 12.0, 5),
                crate::voices::ref_selection::windows(&words, &samples, 16_000, 16_000, 12.0),
            ] {
                assert_eq!(pieces.len(), count);
                if count != 0 {
                    assert!(pieces.iter().any(|c| c.end >= 6.0 && c.end <= next && c.text.contains(inner)));
                    assert!(pieces.iter().any(|c| c.start >= 6.0 && c.text == "后句。"));
                }
            }
        }
    }

    #[test]
    fn only_numerical_overlap_and_eof_noise_are_ignored() {
        let samples = vec![0.2; 14 * 16_000];
        for (seam, end, count) in [
            (6.000000000000001, 14.000000000000002, 2),
            (6.0000625, 14.0, 0),
            (6.0, 14.0000625, 0),
            (6.0, f64::INFINITY, 0),
            (6.0, f64::NAN, 0),
        ] {
            let words = [w("甲.", 0.2, seam), w("乙。", 6.0, end)];
            let pieces = candidates(&words, &samples, 16_000, 4.8, 12.0, 5);
            assert_eq!(pieces.len(), count);
            let found = crate::voices::ref_selection::windows(&words, &samples, 16_000, 16_000, 12.0);
            assert_eq!(found.len(), count);
            for c in found {
                assert!(whole_words_in(&words, 14.0, c.start, c.end).is_some());
            }
        }
    }

    #[test]
    fn strict_padding_spends_the_remaining_time_on_the_lead_first() {
        let samples = [0.0; 14_000];
        let latin = [w("Hello.", 0.5, 12.5)];
        let legacy = candidates(&latin, &samples, 1000, 4.8, 12.0, 1);
        assert_eq!((legacy[0].start, legacy[0].end), (0.35, 12.7));
        let bounded = bounded_candidates(&latin, &samples, 1000, 4.8, 12.0, 1);
        assert_eq!((bounded[0].start, bounded[0].end), (0.5, 12.5));
        for (spoken_end, start, end) in [(12.5, 0.5, 12.5), (12.4, 0.4, 12.4), (12.3, 0.35, 12.35)] {
            let words = [w("你好。", 0.5, spoken_end)];
            let pieces = candidates(&words, &samples, 1000, 4.8, 12.0, 1);
            let piece = &pieces[0];
            assert!(piece.duration <= 12.0 && piece.start <= 0.5 && piece.end >= spoken_end);
            assert!((piece.start - start).abs() < 1e-9 && (piece.end - end).abs() < 1e-9);
        }
        assert!(candidates(&[w("你好。", 0.5, 12.500001)], &samples, 1000, 4.8, 12.0, 1).is_empty());
    }

    #[test]
    fn invalid_timings_cannot_manufacture_a_cjk_pause() {
        let samples = [0.0; 3000];
        for (start, end) in [(f64::NAN, 1.0), (1.0, f64::NAN), (1.0, f64::INFINITY), (-0.1, 1.0), (1.2, 1.1), (1.0, 1.0), (1.0, 3.1)] {
            let mut words = [w("甲", 0.0, 1.0), w("乙", start, end), w("丙。", 2.0, 3.0)];
            assert!(candidates(&words, &samples, 1000, 0.5, 1.0, 2).is_empty());
            assert!(whole_words_in(&words, 3.0, 0.0, 1.0).is_none());
            words[2].word = "Last.".into();
            assert_eq!(candidates(&words, &samples, 1000, 0.5, 1.0, 2).len(), 2);
        }
    }

    #[test]
    fn empty_audio_and_invalid_limits_yield_no_candidates() {
        let samples = [0.0; 1000];
        let words = [w("One.", 0.0, 1.0)];
        assert!(candidates(&words, &[], 1000, 0.5, 1.0, 1).is_empty());
        assert!(candidates(&words, &samples, 0, 0.5, 1.0, 1).is_empty());
        assert!(candidates(&words, &samples, 1000, 0.5, 1.0, 0).is_empty());
        for (min, max) in [(f64::NAN, 1.0), (0.5, f64::INFINITY), (-1.0, 1.0), (0.0, 0.0), (1.5, 1.0)] {
            assert!(candidates(&words, &samples, 1000, min, max, 1).is_empty());
        }
    }

    #[test]
    fn exact_selection_excludes_a_short_neighbour_and_rejects_partial_words() {
        let words = [w("next", 6.01, 6.04), w("two", 4.0, 6.0), w(" ", -1.0, 0.0), w("one", 1.0, 4.0)];
        for end in [6.005, 6.01] {
            assert_eq!(whole_words_in(&words, 7.0, 1.0, end).unwrap(), [&words[3], &words[1]]);
        }
        assert_eq!(whole_words_in(&words, 7.0, 4.0, 6.0).unwrap(), [&words[1]]);
        for (start, end) in [(1.0, 6.03), (1.1, 6.0), (6.0, 6.01), (-0.1, 6.0), (1.0, 7.1), (2.0, 2.0), (6.0, 1.0), (f64::NAN, 6.0)] {
            assert!(whole_words_in(&words, 7.0, start, end).is_none());
        }
        assert!(whole_words_in(&words, f64::INFINITY, 1.0, 6.0).is_none());
    }

    #[test]
    fn the_words_of_a_window_are_timed_from_its_start() {
        let words = vec![w("a", 1.0, 1.4), w("b", 2.0, 2.5), w("c", 5.0, 5.5)];
        let inside = words_within(&words, 0.9, 2.6);
        assert_eq!(inside.iter().map(|x| x.word.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!((inside[0].start - 0.1).abs() < 1e-9);
    }
}
