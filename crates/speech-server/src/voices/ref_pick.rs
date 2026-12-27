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
// Smaller than one PCM frame at every supported reference sample rate.
pub(super) const TIME_EPS: f64 = 1e-8;

fn cjk_sentence_end(text: &str) -> bool {
    text.trim_end().trim_end_matches(['”', '’', '»', '」', '』', '）', '】', '"']).ends_with(['。', '！', '？', '；', '：', '｡', '．'])
}

pub(crate) fn cjk_timed_reference(words: &[Word]) -> bool {
    words.iter().any(|w| cjk_sentence_end(&w.word))
}

/// Keep ASCII clause separators from timestamped transcripts without splitting Han words.
pub(super) fn join_reference_words<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    let mut groups = Vec::new();
    let mut current = Vec::new();
    for word in words.into_iter().map(str::trim).filter(|s| !s.is_empty()) {
        if current.last().is_some_and(|prev: &&str| prev.ends_with([',', '.', '?', '!', ':', ';']))
            && word.starts_with(char::is_alphabetic)
        {
            groups.push(dub_asr::join_text(current.drain(..)));
        }
        current.push(word);
    }
    groups.push(dub_asr::join_text(current));
    groups.join(" ")
}

fn valid_span(word: &Word, total: f64) -> bool {
    word.start >= 0.0 && word.end > word.start && word.end <= total + TIME_EPS
}

/// Return only whole timed units, refusing an invalid interval or a cut through
/// a unit. Used for revision-bound CJK candidates (manual trimming keeps its own policy).
pub(super) fn whole_words_in(words: &[Word], total: f64, start: f64, end: f64) -> Option<Vec<&Word>> {
    if !(start.is_finite() && end.is_finite() && start >= 0.0 && end > start && end <= total + TIME_EPS) {
        return None;
    }
    let mut inside = Vec::new();
    for word in words.iter().filter(|w| !w.word.trim().is_empty()) {
        if !valid_span(word, total) {
            return None;
        }
        if word.end <= start || word.start >= end
            || (word.end <= start + TIME_EPS && word.start < start)
            || (word.start >= end - TIME_EPS && word.end > end) {
            continue;
        }
        if word.start < start - TIME_EPS || word.end > end + TIME_EPS {
            return None;
        }
        inside.push(word);
    }
    inside.sort_by(|a, b| a.start.total_cmp(&b.start));
    (!inside.is_empty()).then_some(inside)
}

pub(crate) fn measured_words(words: &[Word], total: f64, start: f64, end: f64, wav: &std::path::Path, source_rate: u32) -> Result<Vec<Word>, String> {
    let error = || t!("voice-ref-incomplete-timed-window");
    let requested = whole_words_in(words, total, start, end).ok_or_else(error)?;
    let reader = hound::WavReader::open(wav).map_err(|_| error())?;
    let seconds = f64::from(reader.duration()) / f64::from(reader.spec().sample_rate);
    let wire: f64 = format!("{start:.6}").parse().map_err(|_| error())?;
    let rate = f64::from(source_rate);
    let seek = (wire * rate).round() / rate;
    let heard = whole_words_in(words, total, seek, seek + seconds).ok_or_else(error)?;
    if requested != heard || heard.iter().any(|w| w.end - seek > seconds + TIME_EPS) {
        return Err(error());
    }
    Ok(heard.into_iter().map(|w| Word {
        word: w.word.clone(), start: (w.start - seek).max(0.0), end: (w.end - seek).min(seconds),
    }).collect())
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

/// Куски рефа длиной от `min_len` до `max_len` секунд, лучший первым, не больше `limit`, без сильных перекрытий.
pub fn candidates(words: &[Word], samples: &[f32], rates: (u32, u32), min_len: f64, max_len: f64, limit: usize) -> Vec<Candidate> {
    find_candidates(words, samples, rates, min_len, max_len, limit, false)
}

pub(super) fn bounded_candidates(words: &[Word], samples: &[f32], rates: (u32, u32), min_len: f64, max_len: f64, limit: usize) -> Vec<Candidate> {
    find_candidates(words, samples, rates, min_len, max_len, limit, true)
}

// A source-aligned span must also have a whole number of output frames after resampling.
fn snap_timed_window(
    (start, end): (f64, f64), (spoken_start, spoken_end): (f64, f64),
    (before, after): (f64, f64), native_rate: u32, max_len: f64,
) -> Option<(f64, f64)> {
    let rate = f64::from(native_rate);
    let floor = |seconds: f64| ((seconds + TIME_EPS) * rate).floor() as i64;
    let ceil = |seconds: f64| ((seconds - TIME_EPS) * rate).ceil() as i64;
    let mut a = floor(start).max(ceil(before));
    let mut z = ceil(end).min(floor(after));
    let max_frames = floor(max_len);
    if z - a > max_frames {
        a = floor(spoken_start).max(ceil(before));
        z = ceil(spoken_end).min(floor(after));
    }
    let out_rate = native_rate.min(crate::audio::media::REF_MAX_RATE);
    let (mut gcd, mut remainder) = (native_rate, out_rate);
    while remainder != 0 {
        (gcd, remainder) = (remainder, gcd % remainder);
    }
    let stride = i64::from(native_rate / gcd);
    if stride > 1 {
        let a_max = floor(spoken_start);
        let z_min = ceil(spoken_end);
        let a_min = ceil(before).max(a - stride + 1);
        let z_max = floor(after).min(z + stride - 1);
        if a_min > a_max || z_min > z_max {
            return None;
        }
        let out = f64::from(out_rate);
        // Both adjacent output lengths must keep all spoken units and exclude
        // their neighbors; an exact common-grid length is not required.
        let aligned_end = |first: i64| -> Option<i64> {
            let seek = first as f64 / rate;
            let min_output = ((spoken_end - seek - TIME_EPS) * out).ceil().max(1.0) as i64;
            let max_output = ((after.min(seek + max_len) - seek + TIME_EPS) * out).floor() as i64;
            if min_output > max_output { return None; }
            let min_native = (min_output * i64::from(native_rate) + i64::from(out_rate) - 1) / i64::from(out_rate);
            let max_native = max_output * i64::from(native_rate) / i64::from(out_rate);
            let lo = z_min.max(first + min_native);
            let hi = z_max.min(first + max_native).min(first + max_frames);
            (lo <= hi).then(|| z.clamp(lo, hi))
        };
        let preferred = a.clamp(a_min, a_max);
        let mut best = None;
        for distance in 0..stride {
            for first in [preferred - distance, preferred + distance] {
                if first < a_min || first > a_max { continue; }
                if let Some(last) = aligned_end(first) {
                    best = Some((first, last));
                    break;
                }
            }
            if best.is_some() { break; }
        }
        (a, z) = best?;
    }
    if a < ceil(before) || a > floor(spoken_start) || z < ceil(spoken_end)
        || z > floor(after) || z - a > max_frames || z <= a {
        return None;
    }
    Some((a as f64 / rate, z as f64 / rate))
}

fn find_candidates(words: &[Word], samples: &[f32], (sr, native_rate): (u32, u32), min_len: f64, max_len: f64, limit: usize, bound_padding: bool) -> Vec<Candidate> {
    if sr == 0 || native_rate == 0 || limit == 0 {
        return Vec::new();
    }
    let total = samples.len() as f64 / sr as f64;
    let cjk = cjk_timed_reference(words);
    if cjk && words.iter().any(|w| !w.word.trim().is_empty() && !valid_span(w, total)) {
        // Dropping a malformed nonempty interval could create a cut through it.
        return Vec::new();
    }
    let mut words: Vec<_> = words.iter().filter(|word| valid_span(word, total) && !word.word.trim().is_empty()).collect();
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    let n = words.len();
    let mut max_end = 0.0_f64;
    let mut terminal = false;
    let mut terminals = Vec::with_capacity(n);
    let ends: Vec<f64> = words.iter().map(|w| {
        let is_terminal = w.word.trim_end().ends_with(['.', '!', '?', ':', ';', '…']) || cjk_sentence_end(&w.word);
        let end = if cjk { w.end.min(total) } else { w.end };
        if !cjk || end > max_end {
            max_end = end;
            terminal = is_terminal;
        } else if end == max_end {
            terminal |= is_terminal;
        }
        terminals.push(terminal);
        max_end
    }).collect();
    let gap_before = |i: usize| if i == 0 { words[0].start } else { (words[i].start - ends[i - 1]).max(0.0) };
    let gap_after = |j: usize| if j + 1 == n { (total - ends[j]).max(0.0) } else { (words[j + 1].start - ends[j]).max(0.0) };
    let boundary_after = |j: usize| {
        if cjk && words.get(j + 1).is_some_and(|next| next.start < ends[j] - TIME_EPS) {
            return false;
        }
        j + 1 == n || gap_after(j) >= BOUNDARY_GAP || terminals[j]
    };
    let window = |i: usize, j: usize| -> Option<(f64, f64)> {
        let spoken_start = words[i].start;
        let spoken_end = ends[j];
        let padding = if bound_padding || cjk { (max_len - (spoken_end - spoken_start)).max(0.0) } else { f64::INFINITY };
        let lead = (gap_before(i) / 2.0).min(0.15).min(padding);
        let tail = (gap_after(j) / 2.0).min(0.2).min(padding - lead);
        let start = spoken_start - lead;
        let end = spoken_end + tail;
        // Never solve a floating-point padding overrun by shortening spoken audio.
        let (start, end) = if (cjk || bound_padding) && end - start > max_len { (spoken_start, spoken_end) } else { (start, end) };
        let (start, end) = if cjk {
            let before = if i == 0 { 0.0 } else { ends[i - 1] };
            let after = words.get(j + 1).map_or(total, |next| next.start);
            snap_timed_window((start, end), (spoken_start, spoken_end), (before, after), native_rate, max_len)?
        } else { (start, end) };
        Some((start, end))
    };
    let mut all = Vec::new();
    for i in (0..n).filter(|&i| i == 0 || boundary_after(i - 1)) {
        let best = (i..n)
            .filter(|&j| boundary_after(j))
            .take_while(|&j| ends[j] - words[i].start <= max_len + if cjk { TIME_EPS } else { 0.0 })
            .filter(|&j| ends[j] - words[i].start >= min_len)
            .filter_map(|j| window(i, j).map(|(start, end)| (j, start, end)))
            .last();
        let Some((j, start, end)) = best else { continue };
        let max_pause = (i + 1..=j).map(|k| (words[k].start - ends[k - 1]).max(0.0)).fold(0.0, f64::max);
        let snr = snr_db(samples, sr, start, end);
        let clip = clipping(samples, sr, start, end);
        let duration = end - start;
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
        let text = if cjk {
            join_reference_words(words[i..=j].iter().map(|w| w.word.as_str()))
        } else {
            words[i..=j].iter().map(|w| w.word.trim()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
        };
        all.push(Candidate { start, end, duration, max_pause, snr_db: snr, clipping: clip, text, score, issues });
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

    #[test]
    fn source_and_output_grid_preserve_a_touching_sentence() {
        for rate in [88_200, 96_000, 192_000] {
            let start = 0.1 + 3.0 / f64::from(rate);
            let words = [w("\u{7532}\u{3002}", start, 9.0), w("\u{4e59}\u{3002}", 9.0, 14.0)];
            let found = candidates(&words, &vec![0.1; 15_000], (1000, rate), 4.8, 12.0, 5);
            let first = found.iter().find(|c| c.text == words[0].word).unwrap();
            assert_eq!(first.end, 9.0);
            let frames = first.duration * 48_000.0;
            assert!((frames - frames.round()).abs() < 1e-6);
            assert_eq!(whole_words_in(&words, 15.0, first.start, first.end).unwrap(), [&words[0]]);
        }
    }

    #[test]
    fn narrow_88200_window_can_resample_without_an_exact_common_grid() {
        let words = [
            w("\u{524d}。", 0.0, 20.1992),
            w("\u{4e2d}。", 20.1999, 29.0),
            w("\u{5f8c}。", 29.0007, 33.5),
        ];
        for pick in [candidates, bounded_candidates] {
            let found = pick(&words, &vec![0.1; 34_000], (1000, 88_200), 4.8, 12.0, 5);
            assert_eq!(found.len(), 1);
            let c = &found[0];
            assert_eq!(c.text, words[1].word);
            for frames in [(c.duration * 48_000.0).floor(), (c.duration * 48_000.0).ceil()] {
                assert_eq!(whole_words_in(&words, 34.0, c.start, c.start + frames / 48_000.0).unwrap(), [&words[1]]);
            }
        }
    }

    #[test]
    fn numerical_seam_and_eof_are_not_malformed_timings() {
        let words = [
            w("\u{7532}。", 0.2, 6.000000000000001),
            w("\u{4e59}。", 6.0, 14.000000000000002),
        ];
        for pick in [candidates, bounded_candidates] {
            let found = pick(&words, &vec![0.1; 14_000], (1000, 16_000), 4.8, 12.0, 5);
            assert_eq!(found.len(), 2);
            for c in found {
                assert_eq!(whole_words_in(&words, 14.0, c.start, c.end).unwrap().len(), 1);
            }
        }
    }

    #[test]
    fn pcm_grid_at_long_timestamps_uses_seconds_tolerance() {
        let start = 2048.0000625;
        let end = start + 6.0;
        let (a, z) = snap_timed_window((start, end), (start, end), (start, end), 96_000, 12.0).unwrap();
        assert!((a - start).abs() < TIME_EPS);
        assert!((z - end).abs() < TIME_EPS);
    }

    #[test]
    fn native_pcm_grid_tries_an_earlier_complete_window() {
        let words = [
            w("甲。", 0.2000625, 6.0),
            w("乙。", 6.08, 12.2000625),
        ];
        let samples = vec![0.1; 13 * 16_000];
        for pick in [candidates, bounded_candidates] {
            let found = pick(&words, &samples, (16_000, 24_000), 4.8, 12.0, 5);
            assert_eq!(found.len(), 2);
            for candidate in found {
                assert!(candidate.duration <= 12.0 + TIME_EPS);
                for edge in [candidate.start, candidate.end] {
                    assert!((edge * 24_000.0 - (edge * 24_000.0).round()).abs() < TIME_EPS);
                }
                assert_eq!(whole_words_in(&words, 13.0, candidate.start, candidate.end).unwrap().len(), 1);
            }
        }
    }

    #[test]
    fn nested_unit_does_not_own_the_component_terminal() {
        let samples = vec![0.1; 15_000];
        let words = [
            w("甲。", 0.2, 7.0),
            w("乙", 5.0, 6.0),
            w("丙。", 7.08, 14.0),
        ];
        assert_eq!(candidates(&words, &samples, (1000, 1000), 4.8, 12.0, 5).len(), 2);
        let words = [
            w("甲", 0.2, 7.0),
            w("乙。", 5.0, 6.0),
            w("丙。", 7.08, 14.0),
        ];
        assert!(candidates(&words, &samples, (1000, 1000), 4.8, 12.0, 5).is_empty());
    }

    #[test]
    fn mandarin_clause_timing_preserves_whole_units_with_short_gaps() {
        // Synthetic strings and timings only; the captured shape is four coarse units
        // with 80-ms gaps, two comma endings and two ideographic full stops.
        let words = [
            w("第一段,", 0.40, 5.04),
            w("第二段,", 5.12, 8.72),
            w("第三段。", 8.80, 11.84),
            w("第四段。", 11.92, 17.946125),
        ];
        let sr = 16_000;
        let samples = vec![0.1; 287_138];
        let legacy = candidates(&words, &samples, (sr, sr), 4.8, 12.0, 5);
        let bounded = bounded_candidates(&words, &samples, (sr, sr), 4.8, 12.0, 5);
        for found in [legacy, bounded] {
            assert_eq!(found.len(), 2);
            assert!(found.iter().all(|c| c.duration >= 4.8 && c.duration <= 12.0));
            let first = found.iter().find(|c| c.text == "第一段, 第二段, 第三段。").unwrap();
            let last = found.iter().find(|c| c.text == "第四段。").unwrap();
            assert!((first.start - 0.25).abs() < 1e-8);
            assert!((first.end - 11.88).abs() < 1e-8);
            assert!((last.start - 11.88).abs() < 1e-8);
            assert!((last.end - 17.946125).abs() < 1e-8);
            let first_words = words_within(&words, first.start, first.end);
            assert_eq!(first_words.len(), 3);
            assert_eq!(words_within(&words, last.start, last.end).len(), 1);
        }
    }

    #[test]
    fn punctuation_has_to_end_a_nonoverlapping_unit_to_add_a_cjk_cut() {
        let sr = 1_000;
        let samples = vec![0.1; 14_000];
        let pick = |left: &str, right_start: f64| {
            let words = [w(left, 0.2, 6.0), w("下一段", right_start, 13.5)];
            bounded_candidates(&words, &samples, (sr, sr), 4.8, 12.0, 5)
        };
        for terminal in ['。', '！', '？', '；', '：', '｡', '．', '.', '!', '?', '…', ';', ':'] {
            let left = format!("前一段{terminal}  ");
            assert_eq!(pick(&left, 6.08).len(), 2, "{terminal}");
        }
        for left in ["前一段,", "前一段，", "前一段、", "前一。段", "前一！段"] {
            assert!(pick(left, 6.08).is_empty(), "{left}");
        }
        assert!(pick("前一段。", 5.92).is_empty(), "overlap is not safe to split");
    }

    #[test]
    fn cjk_seams_cannot_cut_a_nested_or_equal_start_timed_unit() {
        let sr = 1_000;
        let samples = vec![0.1; 14_000];
        for words in [
            [w("长句", 0.2, 10.0), w("内句。", 5.0, 6.0), w("后句", 6.08, 13.5)],
            [w("长句", 0.2, 10.0), w("内句。", 0.2, 6.0), w("后句", 6.08, 13.5)],
            [w("内句。", 0.2, 6.0), w("长句", 0.2, 10.0), w("后句", 6.08, 13.5)],
            // A legacy gap at 7.0 also cannot become the beginning of a new window
            // while a previous whole timed unit is still speaking.
            [w("长句", 0.2, 13.0), w("内句", 5.0, 6.0), w("后句。", 7.0, 13.5)],
        ] {
            assert!(candidates(&words, &samples, (sr, sr), 4.8, 12.0, 5).is_empty());
            assert!(bounded_candidates(&words, &samples, (sr, sr), 4.8, 12.0, 5).is_empty());
        }
    }

    #[test]
    fn nested_units_leave_a_safe_suffix_start_after_their_maximum_end() {
        let words = [w("长句。", 0.2, 6.0), w("内句", 1.0, 2.0), w("后句。", 6.2, 13.5)];
        for pick in [candidates, bounded_candidates] {
            let found = pick(&words, &vec![0.1; 14_000], (1000, 1000), 4.8, 12.0, 5);
            assert!(found.iter().any(|c| c.text == "后句。" && c.start >= 6.0));
            assert!(found.iter().all(|c| whole_words_in(&words, 14.0, c.start, c.end).is_some()));
        }
    }

    #[test]
    fn invalid_nonempty_cjk_timing_does_not_create_an_artificial_seam() {
        let sr = 1_000;
        let samples = vec![0.1; 14_000];
        for invalid in [w("夹层", 5.9, 14.01), w("夹层", f64::NAN, 9.0), w("夹层", 9.0, 5.9)] {
            let words = [w("一句。", 0.2, 6.0), invalid, w("后句", 6.08, 13.5)];
            assert!(candidates(&words, &samples, (sr, sr), 4.8, 12.0, 5).is_empty());
            assert!(bounded_candidates(&words, &samples, (sr, sr), 4.8, 12.0, 5).is_empty());
            assert!(whole_words_in(&words, 14.0, 0.1, 6.01).is_none());
        }
        let words = [w("First.", 0.2, 6.0), w("Old invalid", 5.9, 14.01), w("Last", 6.08, 13.5)];
        assert_eq!(candidates(&words, &samples, (sr, sr), 4.8, 12.0, 5).len(), 2);
    }

    #[test]
    fn cjk_exact_window_refuses_partial_units_and_ignores_outside_words() {
        let words = [w("一句。", 0.2, 6.0), w("短", 6.01, 6.04), w("后句。", 6.06, 13.6)];
        let strict = whole_words_in(&words, 14.0, 0.1, 6.005).unwrap();
        assert_eq!(strict, [&words[0]]);
        assert!(whole_words_in(&words, 14.0, 0.1, 6.03).is_none());
        assert!(whole_words_in(&words, 14.0, 0.21, 6.005).is_none());
        assert!(whole_words_in(&words, 14.0, 6.04, 6.06).is_none());
        assert_eq!(words_within(&words, 0.1, 6.005).len(), 2, "legacy fuzzy behavior is separate");
    }

    #[test]
    fn fullwidth_sentence_stop_never_shortens_a_timed_unit_at_the_strict_limit() {
        let sr = 1_000;
        let samples = vec![0.1; 19_000];
        let right = w("下一句。", 12.29, 18.5);
        let words = [w("第一句。", 0.2, 12.2), right.clone()];
        for pick in [candidates, bounded_candidates] {
            let at_limit = pick(&words, &samples, (sr, sr), 4.8, 12.0, 5);
            let longest = at_limit.iter().find(|c| c.text == "第一句。").unwrap();
            assert_eq!((longest.start, longest.end, longest.duration), (0.2, 12.2, 12.0));
            assert!(at_limit.iter().all(|c| c.duration <= 12.0));
            let over_limit = [w("第一句。", 0.2, 12.21), right.clone()];
            let found = pick(&over_limit, &samples, (sr, sr), 4.8, 12.0, 5);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].text, "下一句。");
        }
        // Keep the historical Latin runtime padding policy, not the CJK policy.
        let latin = [w("First.", 0.2, 12.2), w("Second.", 12.29, 18.5)];
        let found = candidates(&latin, &samples, (sr, sr), 4.8, 12.0, 5);
        assert!(found.iter().any(|c| c.text == "First." && c.duration > 12.0));
    }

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
        let c = candidates(&words, &x, (sr, sr), 4.0, 12.0, 5);
        assert!(!c.is_empty());
        for k in &c {
            assert!(k.duration <= 12.0 + 0.4, "{k:?}");
            assert!(k.issues.iter().all(|i| *i != "noisy"), "{k:?}");
        }
        assert!(c[0].duration > 9.0, "the best fills the limit: {:?}", c[0]);
        assert!(c[0].text.starts_with("w0"));
        let bounded = bounded_candidates(&words, &x, (sr, sr), 4.0, 12.0, 5);
        assert!(bounded.iter().all(|piece| piece.duration <= 12.0 + 1e-9));
    }

    #[test]
    fn a_noisy_or_clipped_recording_says_so() {
        let words = sentence(0.5, 20);
        let sr = 16_000;
        let mut x = audio(&words, 11.0, sr, 0.3);
        for v in x.iter_mut().step_by(50) {
            *v = 1.0;
        }
        let c = candidates(&words, &x, (sr, sr), 4.0, 12.0, 3);
        assert!(c[0].issues.contains(&"noisy") && c[0].issues.contains(&"clipped"), "{:?}", c[0]);
    }

    #[test]
    fn a_long_pause_inside_is_marked_and_scored_lower() {
        let mut words = sentence(0.5, 6);
        words.extend(sentence(4.5, 6));
        let sr = 16_000;
        let x = audio(&words, 8.0, sr, 0.001);
        let c = candidates(&words, &x, (sr, sr), 3.0, 12.0, 3);
        let whole = c.iter().find(|k| k.duration > 6.0).expect("the window across the pause");
        assert!(whole.issues.contains(&"long_pause") && whole.max_pause > 1.0);
    }

    #[test]
    fn nothing_fits_when_the_speech_is_shorter_than_the_minimum() {
        let words = sentence(0.2, 3);
        let x = audio(&words, 2.0, 16_000, 0.001);
        assert!(candidates(&words, &x, (16_000, 16_000), 4.0, 12.0, 3).is_empty());
        assert!(candidates(&[], &x, (16_000, 16_000), 4.0, 12.0, 3).is_empty());
    }

    #[test]
    fn mandarin_sentences_without_pauses_keep_words_and_closing_quotes_together() {
        let words = ["去", "银行", "。", "行走", "吗", "？」", "等", "一", "下"]
            .into_iter().enumerate().map(|(i, token)| w(token, i as f64, (i + 1) as f64)).collect::<Vec<_>>();
        let audio = audio(&words, 9., 16000, 0.001);
        let pieces = candidates(&words, &audio, (16000, 16000), 2.5, 3., 4);
        assert_eq!(pieces.len(), 3);
        for text in ["去银行。", "行走吗？」", "等一下"] {
            assert!(pieces.iter().any(|p| p.text == text), "{pieces:?}");
        }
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
        let c = candidates(&words, &x, (16_000, 16_000), 4.0, 12.0, 3);
        assert!(!c.is_empty());
        assert!(c[0].text.ends_with('.') && c[0].duration <= 12.4, "{:?}", c[0]);
    }

    #[test]
    fn the_words_of_a_window_are_timed_from_its_start() {
        let words = vec![w("a", 1.0, 1.4), w("b", 2.0, 2.5), w("c", 5.0, 5.5)];
        let inside = words_within(&words, 0.9, 2.6);
        assert_eq!(inside.iter().map(|x| x.word.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!((inside[0].start - 0.1).abs() < 1e-9);
    }
}
