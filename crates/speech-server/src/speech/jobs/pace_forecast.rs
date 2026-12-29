use std::collections::{HashMap, HashSet};

const MIN_SAMPLES: usize = 3;

#[derive(Default)]
pub(super) struct Rates {
    groups: HashMap<String, Vec<(String, f64)>>,
    recordings: HashSet<String>,
}

impl Rates {
    pub(super) fn insert(&mut self, group: String, block: String, recording: String, seconds: f64, syllables: usize) {
        if syllables == 0 || !seconds.is_finite() || seconds <= 0.0 || !self.recordings.insert(recording) {
            return;
        }
        self.groups.entry(group).or_default().push((block, seconds / syllables as f64));
    }

    pub(super) fn estimate(&self, group: &str, block: &str, syllables: usize, pauses: f64) -> Option<(f64, usize, f64)> {
        if syllables == 0 || !pauses.is_finite() || pauses < 0.0 {
            return None;
        }
        let mut rates: Vec<f64> = self.groups.get(group)?.iter()
            .filter(|(id, _)| id != block).map(|(_, rate)| *rate).collect();
        if rates.len() < MIN_SAMPLES {
            return None;
        }
        rates.sort_by(f64::total_cmp);
        let median = rates[rates.len() / 2];
        let mut deviations: Vec<f64> = rates.iter().map(|rate| (rate - median).abs()).collect();
        deviations.sort_by(f64::total_cmp);
        let seconds = median * syllables as f64 + pauses;
        let spread = deviations[deviations.len() / 2] * syllables as f64;
        (seconds.is_finite() && spread.is_finite()).then_some((seconds, rates.len(), spread))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_rates_exclude_the_target_and_duplicate_recordings() {
        let mut rates = Rates::default();
        for (id, secs) in [("a", 2.0), ("b", 2.2), ("c", 1.8), ("target", 20.0)] {
            rates.insert("voice".into(), id.into(), id.into(), secs, 10);
        }
        rates.insert("voice".into(), "duplicate".into(), "a".into(), 50.0, 10);
        let (seconds, samples, spread) = rates.estimate("voice", "target", 10, 3.0).unwrap();
        assert!((seconds - 5.0).abs() < 1e-9);
        assert_eq!(samples, 3);
        assert!((spread - 0.2).abs() < 1e-9);
        assert!(rates.estimate("other", "target", 10, 0.0).is_none());
    }

    #[test]
    fn rejects_unusable_inputs_and_small_groups() {
        let mut rates = Rates::default();
        rates.insert("v".into(), "a".into(), "a".into(), f64::NAN, 1);
        rates.insert("v".into(), "b".into(), "b".into(), 1.0, 0);
        rates.insert("v".into(), "c".into(), "c".into(), 1.0, 1);
        assert!(rates.estimate("v", "target", 1, 0.0).is_none());
        assert!(rates.estimate("v", "target", 0, 0.0).is_none());
        assert!(rates.estimate("v", "target", 1, f64::NAN).is_none());
    }

    #[test]
    fn independent_synthetic_phrases_compare_voice_and_table() {
        let mut rates = Rates::default();
        for (voice, rate) in [("fast", 0.12), ("slow", 0.4)] {
            for (id, syllables) in [("train1", 8), ("train2", 12), ("train3", 16)] {
                rates.insert(voice.into(), id.into(), format!("{voice}-{id}"), rate * syllables as f64, syllables);
            }
        }
        for (voice, rate) in [("fast", 0.12), ("slow", 0.4)] {
            let mut voice_error = 0.0;
            let mut table_error = 0.0;
            let mut voice_missed = 0;
            let mut table_missed = 0;
            for text in ["Mama made marmalade", "A familiar melody", "The rain is falling"] {
                let syllables = crate::audio::flags::syllables(text);
                let actual = rate * syllables as f64;
                let cue = actual * 0.9;
                let predicted = rates.estimate(voice, "held-out", syllables, 0.0).unwrap().0;
                let table = dub_core::fit::estimate(text, dub_core::fit::table_cps("en"));
                voice_error += (predicted - actual).abs();
                table_error += (table - actual).abs();
                voice_missed += usize::from(actual > cue && predicted <= cue);
                table_missed += usize::from(actual > cue && table <= cue);
            }
            println!("{voice}: voice absolute error {voice_error:.3}, missed {voice_missed}; table absolute error {table_error:.3}, missed {table_missed}");
            assert!(voice_error < 1e-9);
            assert_eq!(voice_missed, 0);
        }
    }
}
