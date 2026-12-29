use crate::performance::features::{
    self, Aggregate, Analysis, Boundary, Interval, Missing, Observation, PaceRule, ReviewedRhythm,
};
use std::collections::BTreeMap;

// Only server-reviewed intervals enter here. Capture language segments are not timed words.
pub(in crate::speech) fn reviewed<'a>(
    analysis: &Analysis, cut: Interval, units: &[Interval], rule: PaceRule<'a>,
    boundaries: &[Boundary], inserted: &[Interval],
) -> Result<ReviewedRhythm<'a>, Missing> {
    let project = |ranges: &[Interval]| ranges.iter()
        .map(|&range| analysis.native_interval(cut, range)).collect::<Result<Vec<_>, _>>();
    analysis.reviewed_rhythm(&project(units)?, rule, boundaries, &project(inserted)?)
}

pub(in crate::speech) fn calibration(
    observations: &[Observation<'_>], rhythms: &[ReviewedRhythm<'_>],
) -> Result<BTreeMap<String, Aggregate>, Missing> {
    let first = rhythms.first().ok_or(Missing::Unverified)?;
    if observations.len() != rhythms.len() || observations.iter().zip(rhythms).any(|(obs, rhythm)| {
        rhythm.pace.rule != first.pace.rule || obs.language != rhythm.pace.rule.language
            || !rhythm.classes.iter().any(|(_, stats)| stats.boundaries > 0)
            || first.classes.iter().any(|(class, stats)| {
                rhythm.classes.get(class).is_none_or(|other| other.boundaries != stats.boundaries)
            })
    }) {
        return Err(Missing::Incompatible);
    }
    features::aggregate(observations)
}

pub(in crate::speech) fn relative(
    observations: &[Observation<'_>; 2], rhythms: &[ReviewedRhythm<'_>; 2],
    neutral_confirmed: bool, class: Boundary,
) -> Result<f64, Missing> {
    if !neutral_confirmed { return Err(Missing::Unverified); }
    calibration(observations, rhythms)?;
    rhythms[0].relative_to(&rhythms[1], class)
}
