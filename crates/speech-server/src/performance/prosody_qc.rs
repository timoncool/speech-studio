mod source_pause;

pub(crate) use source_pause::{neighbors_at, QuietMasks, SourcePause};

pub(crate) fn reading_boundary(text: &str, after: u32, permitted: &std::collections::BTreeSet<u32>) -> bool {
    let at = after as usize;
    let chars: Vec<_> = text.chars().collect();
    if at == 0 || at >= chars.len() || !permitted.contains(&after)
        || super::alignment_line::inside_compound(text, after)
        || !chars[at - 1].is_alphanumeric()
    {
        return false;
    }
    let next = chars[at..].iter().position(|c| c.is_alphanumeric());
    next.is_some_and(|gap| {
        permitted.contains(&((at + gap) as u32))
            && (gap > 0 || [chars[at-1], chars[at]].into_iter().all(crate::audio::flags::is_cjk))
            && chars[at..at + gap].iter().all(|c| c.is_whitespace() || ".,;:!?…。！？，；：".contains(*c))
    })
}

use super::{features::{Analysis, Missing, PaceRule, Tone, Unit, VERSION}, types::AudioSlice};
use serde_json::{json, Value};

pub(crate) fn melody(analysis: &Analysis, lang: &str) -> Value {
    let pitch = match lang.split('-').next() {
        Some("ru" | "en" | "de" | "es" | "fr" | "pt" | "it") => analysis.line_pitch(Tone::NonTonal, None),
        Some("zh" | "yue" | "vi" | "th") => Err(Missing::LexicalTone),
        _ => Err(Missing::Unverified),
    };
    match pitch {
        Ok(line) => json!({"span_st":line.span_st,"confidence":line.confidence,
            "final_st_per_s":line.final_st_per_s.ok(),"final_reason":line.final_st_per_s.err()}),
        Err(reason) => json!({"reason":reason}),
    }
}

pub(crate) fn timing(
    analysis: &Analysis, audio: &AudioSlice, pcm: &[f32], sound: &crate::audio::flags::Features, lang: &str,
    words: &[[u32; 2]], protected: &[bool],
) -> Result<Value, Missing> {
    if words.is_empty() || protected.len() + 1 != words.len() {
        return Err(Missing::Unverified);
    }
    let masks = QuietMasks::new(audio, pcm)?;
    let cut = [audio.from as usize, audio.to as usize];
    let frame = |seconds: f64| audio.from + (seconds * audio.sample_rate as f64).round() as u32;
    let mut runs = sound.quiet.iter().map(|&(a,b)| [frame(a),frame(b)]).peekable();
    let mut units = Vec::new();
    let mut pauses = Vec::new();
    let mut first = words[0][0];
    for (i, &[a, b]) in words.iter().enumerate() {
        if a >= b || a < audio.from || b > audio.to || i > 0 && words[i-1][1] > a {
            return Err(Missing::Boundary);
        }
        while let Some([start, end]) = runs.next_if(|gap| gap[0] < b) {
            if a < start && end < b {
                let core = masks.core([a,start], [end,b]);
                pauses.push(json!({"inside":[a,b],"quiet":core.ok(),"reason":core.err(),
                    "suspected_inside_word":core.is_ok()}));
            }
        }
        if i + 1 == words.len() || !protected[i] {
            units.push(analysis.native_interval(cut, [first as usize, b as usize])?);
            if let Some(next) = words.get(i + 1) { first = next[0]; }
        }
        if let Some(&right) = words.get(i + 1).filter(|right| b < right[0]) {
            let core = masks.core([a,b], right);
            pauses.push(json!({"between":[b,right[0]],"quiet":core.ok(),"reason":core.err(),
                "suspected_inside_word":protected[i] && core.is_ok()}));
        }
    }
    let pace = analysis.measured_pace(&units, PaceRule { unit: Unit::Word, language: lang, version: VERSION });
    let rate = match pace {
        Ok(rate) => json!({"per_s":rate.full_per_s,"active_per_s":rate.active_per_s}),
        Err(reason) => json!({"reason":reason}),
    };
    Ok(json!({"pace":rate,"pauses":pauses,"words":words}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::performance::{features, types::digest};

    #[test]
    fn relative_pause_never_maps_repeated_words_between_readings() {
        use crate::performance::{
            alignment::{Alignment, tests::{fixture, review_context}},
            alignment_line::{Observation, RecognizedLine}, types::{LineAnchor, Transcript},
        };
        let source = "да да";
        let (reading, plan, map) = fixture(source);
        let alignment = Alignment {
            reading: &reading, plan: &plan, map: &map, source, normalized: source, stressed: source, engine: source,
        };
        let context = review_context(&alignment, source);
        let transcript = Transcript { text: source.into(), rev: 2, confirmed: true };
        let words = [[320, 3520], [6720, 9920]].map(|frames| Observation { text: "да", frames, language: "ru" });
        let mut pcm = vec![0.25; 19680];
        pcm[3520..5440].fill(0.0);
        let allowed = (0..=30).collect();
        let review = |frame| {
            let line = RecognizedLine {
                context: &context, original: source, transcript: &transcript, words: &words,
                pronunciation_confirmed: true, anchors: &[LineAnchor { after: 2, frame }], pcm: &pcm,
            };
            let evidence = alignment.review_line(&line, &context, &|_| true).unwrap();
            SourcePause::verified(&evidence, &context, 2, source, &allowed)
        };
        assert!(review(3840).is_err());
        assert!(review(5759).is_err());
        let pause = review(4800).unwrap();
        assert_eq!(pause.core, [3840, 5760]);
        assert_eq!(pause.frames(24000).unwrap(), 2880);
        let target = "нет нет потом";
        let (reading, plan, map) = fixture(target);
        let next = Alignment {
            reading: &reading, plan: &plan, map: &map, source: target, normalized: target,
            stressed: target, engine: target,
        };
        assert_eq!(pause.propose(&next, 7, &allowed).unwrap(), "medium");
        assert!(pause.propose(&next, 2, &allowed).is_err());
        let protected = (0..=30).filter(|&i| i != 7).collect();
        assert!(pause.propose(&next, 7, &protected).is_err());
    }

    #[test]
    fn repeated_words_only_offer_the_selected_allowed_junction() {
        let allowed = (0..=30).filter(|&i| i != 5).collect();
        assert!(reading_boundary("да да потом", 2, &allowed));
        assert!(!reading_boundary("да да потом", 5, &allowed));
        for after in [0, 1, 4, 5, 7, 8] {
            assert!(!reading_boundary("куда-то", after, &allowed));
        }
    }

    #[test]
    fn single_recognition_separates_quiet_from_timestamp_gaps() {
        let mut pcm = vec![0.2; 16000];
        pcm[4800..8000].fill(0.0);
        let audio = AudioSlice { hash:digest("fixture"), format:"pcm_s16le_mono".into(),
            from:0, to:16000, sample_rate:16000 };
        let analysis = features::analyze(&pcm, 16000).unwrap();
        let sound = crate::audio::flags::measure(&pcm, 16000, false, false);
        let result = timing(&analysis, &audio, &pcm, &sound, "ru", &[[0,4800],[8000,11000],[12000,16000]], &[true,false]).unwrap();
        assert_eq!(result["pauses"][0]["quiet"], json!([4800,8000]));
        assert_eq!(result["pauses"][0]["suspected_inside_word"], true);
        assert!(result["pauses"][1]["quiet"].is_null());
        assert_eq!(result["pace"]["per_s"], 2.0);
        let whole = timing(&analysis, &audio, &pcm, &sound, "ru", &[[0,16000]], &[]).unwrap();
        assert_eq!(whole["pauses"][0]["suspected_inside_word"], true);
        assert_eq!(whole["pauses"][0]["quiet"], json!([4800,8000]));
        assert!(melody(&analysis, "ru")["reason"].is_string());
        assert_eq!(melody(&analysis, "zh")["reason"], "lexical_tone");
    }
}
