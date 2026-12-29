use super::types::{digest, line_language_plan_digest, Focus, LanguagePlan, LineReviewContext,
    LineReviewEvidence, RangeMap, Reading, Status};

pub(crate) struct Alignment<'a> {
    pub reading: &'a Reading,
    pub plan: &'a LanguagePlan,
    pub map: &'a RangeMap,
    pub source: &'a str,
    pub normalized: &'a str,
    pub stressed: &'a str,
    pub engine: &'a str,
}

impl Alignment<'_> {
    pub(crate) fn project_at(
        &self, focus: &Focus, frame: u32, permitted: &impl Fn(u32) -> bool,
        evidence: &LineReviewEvidence, current: &LineReviewContext,
    ) -> Result<[u32; 2], Status> {
        let projected = self.project(focus, permitted, Some((evidence, current)))?;
        let receipt = evidence.revalidate(current)?;
        if !receipt.units.iter().any(|unit| {
            focus.from <= unit.source[0] && unit.source[1] <= focus.to
                && (unit.frames[0]..unit.frames[1]).contains(&frame)
        }) {
            return Err(Status::Inapplicable);
        }
        Ok(projected)
    }

    pub(crate) fn project(
        &self, focus: &Focus, permitted: &impl Fn(u32) -> bool,
        review: Option<(&LineReviewEvidence, &LineReviewContext)>,
    ) -> Result<[u32; 2], Status> {
        self.plan.check(self.source, self.reading, permitted)?;
        focus.check(self.source)?;
        if self.reading.prepared_digest != digest(self.engine) {
            return Err(Status::Stale);
        }
        if !permitted(focus.from) || !permitted(focus.to) {
            return Err(Status::Inapplicable);
        }
        if let Some((evidence, context)) = review {
            if context.original != self.reading.original || context.selected != self.reading.selected
                || context.prepared_digest != self.reading.prepared_digest
                || context.language_plan_digest != line_language_plan_digest(self.plan)?
            {
                return Err(Status::Stale);
            }
            let receipt = evidence.revalidate(context)?;
            let length = self.source.chars().count();
            if !receipt.pronunciation_confirmed || !evidence.contains_focus(focus)
                || [focus.from, focus.to].into_iter().any(|at|
                    super::alignment_line::inside_compound(self.source, at))
                || self.plan.segments.iter().any(|s| [s.from, s.to].into_iter()
                    .any(|edge| focus.from < edge && edge < focus.to))
                || receipt.units.iter().any(|unit| {
                    unit.source[1] as usize > length
                        || !permitted(unit.source[0]) || !permitted(unit.source[1])
                        || self.plan.speech_at(unit.source[0]).effective != unit.speech_lang
                        || self.plan.segments.iter().any(|s| [s.from, s.to].into_iter()
                            .any(|edge| unit.source[0] < edge && edge < unit.source[1]))
                })
            {
                return Err(Status::Inapplicable);
            }
        }
        self.map.project(self.source, self.normalized, self.stressed, self.engine, focus)
    }
}

#[cfg(test)]
#[path = "alignment_tests.rs"]
pub(super) mod tests;
