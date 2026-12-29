//! Detached V1 wire contract. See contracts/performance-v1 for scope and attribution.
use serde::{de::Error, Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[path = "dto.rs"]
mod dto;
pub use dto::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Version;

impl From<Version> for u8 {
    fn from(_: Version) -> u8 {
        1
    }
}

impl TryFrom<u8> for Version {
    type Error = &'static str;

    fn try_from(n: u8) -> Result<Self, Self::Error> {
        match n {
            1 => Ok(Self),
            _ => Err("unknown performance version"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub enum Status {
    Invalid = 400,
    Stale = 409,
    Inapplicable = 422,
}

impl From<Status> for u16 {
    fn from(status: Status) -> u16 {
        status as u16
    }
}

impl TryFrom<u16> for Status {
    type Error = &'static str;

    fn try_from(n: u16) -> Result<Self, Self::Error> {
        match n {
            400 => Ok(Self::Invalid),
            409 => Ok(Self::Stale),
            422 => Ok(Self::Inapplicable),
            _ => Err("unknown performance error"),
        }
    }
}
use Status::*;

pub fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

fn is_hash(value: &str) -> bool {
    value.len() == 64
        && value.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

macro_rules! checks {
    (@optional $name:ident : $ty:ty) => {
        pub fn $name<'de, D: Deserializer<'de>>(d: D) -> Result<Option<$ty>, D::Error> {
            required::$name(d).map(Some)
        }
    };
    (@required $name:ident : $ty:ty) => {};
    ($($kind:ident $name:ident : $ty:ty => $test:expr),+ $(,)?) => {
        mod required {
            use super::*;
            $(pub fn $name<'de, D: Deserializer<'de>>(d: D) -> Result<$ty, D::Error> {
                let value = <$ty>::deserialize(d)?;
                if !($test)(&value) {
                    return Err(D::Error::custom(concat!("invalid ", stringify!($name))));
                }
                Ok(value)
            })+
        }
        mod present {
            use super::*;
            $(checks!(@$kind $name : $ty);)+
        }
    };
}

checks! {
    optional positive: u32 => |v: &u32| *v > 0,
    required revision: u64 => |v: &u64| *v < (1u64 << 53),
    optional seed: String => |v: &str| v.parse::<u64>().is_ok_and(|n| n.to_string() == v),
    optional string: String => |v: &str| !v.trim().is_empty(),
    optional hash: String => |v: &str| is_hash(v),
    required hash_list: Vec<String> => |v: &[String]| v.iter().all(|s| is_hash(s)),
    optional string_list: Vec<String> => |v: &[String]| v.iter().all(|s| !s.trim().is_empty()),
    required string_map: BTreeMap<String, String> => |v: &BTreeMap<String, String>| v.values().all(|s| !s.trim().is_empty()),
    optional unit: f64 => |v: &f64| (0.0..=1.0).contains(v),
}

pub fn digest(text: &str) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(text.as_bytes()) {
        write!(hex, "{byte:02x}").expect("writing to a string");
    }
    hex
}

pub fn omit_performance(section: &Option<Performance>) -> bool {
    section.as_ref().is_none_or(Performance::is_empty)
}

impl Performance {
    pub fn is_empty(&self) -> bool {
        self.characters.as_ref().is_none_or(Vec::is_empty)
            && self.styles.as_ref().is_none_or(Vec::is_empty)
            && self.samples.as_ref().is_none_or(Vec::is_empty)
            && self.scenes.as_ref().is_none_or(Vec::is_empty)
            && self.bindings.as_ref().is_none_or(Vec::is_empty)
            && self.plans.as_ref().is_none_or(Vec::is_empty)
            && self.takes.as_ref().is_none_or(Vec::is_empty)
    }
}

impl JobSnapshot {
    pub fn check(&self, current: &Self) -> Result<(), Status> {
        if self == current {
            Ok(())
        } else {
            Err(Stale)
        }
    }
}

/// Ephemeral only: the recipe must not retain the private transcript.
#[derive(Debug, PartialEq)]
pub struct PreparedReference<'a> {
    pub effective: Effective,
    pub ref_text: Option<&'a str>,
    pub x_vector_only_mode: Option<bool>,
}

fn qwen_clone(engine: &str, kind: VoiceKind) -> bool {
    kind == VoiceKind::Clone && matches!(engine, "qwen3-tts" | "qwen3-tts-ru")
}

pub fn prepare_reference<'a>(
    engine: &str,
    kind: VoiceKind,
    request: Option<Requested>,
    excerpt_text: Option<&'a str>,
) -> Result<Option<PreparedReference<'a>>, Status> {
    let mode = request.unwrap_or(Requested::Auto);
    if !qwen_clone(engine, kind) {
        return if mode == Requested::Auto {
            Ok(None)
        } else {
            Err(Inapplicable)
        };
    }
    let text = excerpt_text.filter(|s| !s.trim().is_empty());
    if mode == Requested::InContext && text.is_none() {
        return Err(Inapplicable);
    }
    if mode == Requested::XVectorOnly || text.is_none() {
        Ok(Some(PreparedReference {
            effective: Effective::XVectorOnly,
            ref_text: None,
            x_vector_only_mode: Some(true),
        }))
    } else {
        Ok(Some(PreparedReference {
            effective: Effective::InContext,
            ref_text: text,
            x_vector_only_mode: None,
        }))
    }
}

impl ReferencePolicy {
    fn valid(&self) -> bool {
        self.audio.from < self.audio.to
            && self.audio.sample_rate > 0
            && (self.effective == Effective::InContext) == self.transcript_hash.is_some()
            && !matches!(
                (self.requested, self.effective),
                (Requested::InContext, Effective::XVectorOnly)
                    | (Requested::XVectorOnly, Effective::InContext)
            )
    }

    pub fn check(&self, sent: &PreparedReference<'_>, audio: &AudioSlice) -> Result<(), Status> {
        if !self.valid()
            || self.effective != sent.effective
            || self.transcript_hash != sent.ref_text.map(digest)
            || self.audio != *audio
            || self.effective == Effective::InContext
                && (sent.ref_text.is_none_or(|s| s.trim().is_empty()) || sent.x_vector_only_mode.is_some())
            || self.effective == Effective::XVectorOnly
                && (sent.ref_text.is_some() || sent.x_vector_only_mode != Some(true))
        {
            return Err(Stale);
        }
        Ok(())
    }
}

pub fn scalar_slice(text: &str, [from, to]: [u32; 2]) -> Result<&str, Status> {
    if from > to {
        return Err(Invalid);
    }
    let byte = |n: u32| {
        text.char_indices()
            .map(|(i, _)| i)
            .chain([text.len()])
            .nth(n as usize)
            .ok_or(Invalid)
    };
    Ok(&text[byte(from)?..byte(to)?])
}

impl Focus {
    pub fn check(&self, text: &str) -> Result<(), Status> {
        if self.from >= self.to {
            return Err(Invalid);
        }
        if scalar_slice(text, [self.from, self.to])? != self.expected {
            return Err(Stale);
        }
        Ok(())
    }
}

impl TextMap {
    pub fn check(&self, src: &str, dst: &str) -> Result<(), Status> {
        if self.src_hash != digest(src) || self.dst_hash != digest(dst) {
            return Err(Stale);
        }
        let offsets = |s: &str| {
            s.char_indices()
                .map(|(i, _)| i)
                .chain([s.len()])
                .collect::<Vec<_>>()
        };
        let src_offsets = offsets(src);
        let dst_offsets = offsets(dst);
        let range = |offsets: &[usize], [from, to]: [u32; 2]| {
            if from > to || to as usize >= offsets.len() {
                return Err(Invalid);
            }
            Ok(offsets[from as usize]..offsets[to as usize])
        };
        let mut pos = [0, 0];
        for step in &self.steps {
            if [step.src[0], step.dst[0]] != pos {
                return Err(Invalid);
            }
            let a = &src[range(&src_offsets, step.src)?];
            let b = &dst[range(&dst_offsets, step.dst)?];
            let valid = match step.kind {
                MapKind::Copy => !a.is_empty() && a == b,
                MapKind::Replace => !a.is_empty() && !b.is_empty(),
                MapKind::Insert => a.is_empty() && !b.is_empty(),
                MapKind::Delete => !a.is_empty() && b.is_empty(),
            };
            if !valid {
                return Err(Invalid);
            }
            if let Some([start, end]) = step.owner {
                if step.kind != MapKind::Insert
                    || start >= end
                    || !(start..=end).contains(&step.src[0])
                {
                    return Err(Invalid);
                }
                let unit = &src[range(&src_offsets, [start, end])?];
                if unit.trim() != unit || unit.contains(['<', '>']) {
                    return Err(Invalid);
                }
            }
            pos = [step.src[1], step.dst[1]];
        }
        if pos[0] as usize != src_offsets.len() - 1 || pos[1] as usize != dst_offsets.len() - 1 {
            return Err(Invalid);
        }
        Ok(())
    }

    pub fn project(&self, src: &str, dst: &str, [a, b]: [u32; 2]) -> Result<[u32; 2], Status> {
        self.check(src, dst)?;
        if a >= b || b as usize > src.chars().count() {
            return Err(Invalid);
        }
        let mut out: Option<[u32; 2]> = None;
        for step in &self.steps {
            let [x, y] = step.src;
            if step.kind == MapKind::Insert {
                // A position alone cannot distinguish a prefix from a suffix or markup.
                if let Some([left, right]) = step.owner {
                    if b <= left || right <= a {
                        continue;
                    }
                    if a > left || b < right {
                        return Err(Inapplicable);
                    }
                } else {
                    if a < x && x < b {
                        return Err(Inapplicable);
                    }
                    continue;
                }
            } else if b <= x || y <= a {
                continue;
            }
            let [u, v] = step.dst;
            let span = match step.kind {
                MapKind::Copy => [u + (a.max(x) - x), u + (b.min(y) - x)],
                MapKind::Replace if a > x || b < y => return Err(Inapplicable),
                MapKind::Delete => continue,
                _ => [u, v],
            };
            // A single interval cannot represent disjoint owners at the same boundary.
            if let Some(bounds) = &mut out {
                if bounds[1] != span[0] {
                    return Err(Inapplicable);
                }
                bounds[1] = span[1];
            } else {
                out = Some(span);
            }
        }
        out.ok_or(Inapplicable)
    }
}

impl RangeMap {
    pub fn project(
        &self,
        source: &str,
        normalized: &str,
        stressed: &str,
        engine: &str,
        focus: &Focus,
    ) -> Result<[u32; 2], Status> {
        focus.check(source)?;
        let n = self.sn.project(source, normalized, [focus.from, focus.to])?;
        let u = self.nu.project(normalized, stressed, n)?;
        self.ue.project(stressed, engine, u)
    }
}

/// The caller supplies trusted grapheme, markup and pronunciation-group boundaries.
impl LanguagePlan {
    pub fn check(
        &self,
        text: &str,
        reading: &Reading,
        permitted: &impl Fn(u32) -> bool,
    ) -> Result<(), Status> {
        if reading.requires_translation && (!reading.approved || reading.original == reading.selected) {
            return Err(Inapplicable);
        }
        if digest(text) != reading.selected.digest {
            return Err(Stale);
        }
        if reading.original != reading.selected && !reading.approved {
            return Err(Inapplicable);
        }
        let mut end = 0;
        for segment in &self.segments {
            if segment.from < end || segment.from >= segment.to {
                return Err(Invalid);
            }
            if scalar_slice(text, [segment.from, segment.to])? != segment.expected {
                return Err(Stale);
            }
            if !permitted(segment.from) || !permitted(segment.to) {
                return Err(Inapplicable);
            }
            end = segment.to;
        }
        Ok(())
    }

    pub fn speech_at(&self, offset: u32) -> &Language {
        self.segments
            .iter()
            .find(|s| (s.from..s.to).contains(&offset))
            .map_or(&self.speech_lang, |s| &s.speech_lang)
    }
}

pub fn resolve_speech<'a>(
    legacy: &'a Language,
    project: Option<&'a Language>,
    character: Option<&'a Language>,
    block: Option<&'a Language>,
    segment: Option<&'a Language>,
) -> &'a Language {
    segment.or(block).or(character).or(project).unwrap_or(legacy)
}

impl PerformanceSample {
    pub fn check(&self) -> Result<(), Status> {
        if self.audio.from >= self.audio.to
            || self.audio.sample_rate == 0
            || (self.purpose == Purpose::Line) != self.reading.is_some()
        {
            return Err(Invalid);
        }
        if self.availability == Availability::Available {
            if self.asset_id.is_none() {
                return Err(Invalid);
            }
        } else if self.asset_id.is_some() || self.transcript.is_some() {
            return Err(Invalid);
        }
        let mut end = self.audio.from;
        for part in &self.segments {
            if part.from < end || part.from >= part.to || part.to > self.audio.to {
                return Err(Invalid);
            }
            end = part.to;
        }
        Ok(())
    }
}

impl PerformancePlan {
    /// Structural eligibility only. No proof of handler availability or audio approval.
    pub fn check(&self, sample: Option<&PerformanceSample>) -> Result<(), Status> {
        let snap = &self.snapshot;
        let link = &snap.transition;
        let map = &self.range_map;
        if map.version != snap.map_version
            || map.sn.src_hash != snap.reading.selected.digest
            || map.sn.dst_hash != map.nu.src_hash
            || map.nu.dst_hash != map.ue.src_hash
        {
            return Err(Stale);
        }
        if link.unavailable.is_some() {
            return Err(Inapplicable);
        }
        if !matches!(
            (link.mode, link.source, &link.previous),
            (LinkMode::Explicit | LinkMode::Live, Source::MatchPrevious, Some(_))
                | (LinkMode::Automatic, Source::Continuation, Some(_))
                | (LinkMode::Off, Source::OwnRef | Source::Library, None)
        ) {
            return Err(Invalid);
        }
        let qwen = qwen_clone(&self.engine, self.voice_kind);
        if !qwen && snap.reference_mode != Requested::Auto {
            return Err(Inapplicable);
        }
        if qwen != self.reference_policy.is_some() {
            return Err(Invalid);
        }
        if let Some(policy) = &self.reference_policy {
            if policy.requested != snap.reference_mode
                || policy.source != link.source
                || policy.speech_lang != snap.language_plan.speech_lang.effective
                || snap
                    .language_plan
                    .voice_ref_lang
                    .as_ref()
                    .is_none_or(|l| l.effective != policy.voice_ref_lang)
                || !snap.references.contains(&policy.audio.hash)
            {
                return Err(Stale);
            }
            if !policy.valid() {
                return Err(Invalid);
            }
        }
        if self.sample.is_some() != sample.is_some() {
            return Err(Inapplicable);
        }
        if let Some(s) = sample {
            s.check()?;
            if self.sample.as_ref().is_none_or(|r| r.id != s.id || r.purpose != s.purpose) {
                return Err(Stale);
            }
            if self.reference_policy.as_ref().is_some_and(|p| p.audio.hash == s.audio.hash) {
                return Err(Inapplicable);
            }
            if s.purpose == Purpose::Line {
                if s.reading.as_ref() != Some(&snap.reading.selected) {
                    return Err(Stale);
                }
                if s.sample_lang != snap.language_plan.speech_lang.effective && s.segments.is_empty() {
                    return Err(Inapplicable);
                }
            }
        }
        if (self.route == Route::VoiceConversion) != self.conversion.is_some() {
            return Err(Invalid);
        }
        match self.route {
            Route::TtsStyle if sample.is_some_and(|s| s.purpose != Purpose::Style) => {
                Err(Inapplicable)
            }
            Route::TtsLine | Route::VoiceConversion
                if sample.is_none_or(|s| s.purpose != Purpose::Line) =>
            {
                Err(Inapplicable)
            }
            Route::VoiceConversion => {
                let vc = self.conversion.as_ref().ok_or(Invalid)?;
                let s = sample.ok_or(Inapplicable)?;
                if s.id != vc.sample_id
                    || s.rev != vc.sample_rev
                    || s.audio != vc.input
                    || s.storage != vc.storage
                {
                    return Err(Stale);
                }
                if !vc.consent
                    || !s.consent
                    || !vc.full_line
                    || !vc.transcript_confirmed
                    || s.transcript.as_ref().is_none_or(|t| !t.confirmed)
                    || s.availability != Availability::Available
                    || link.source != Source::Library
                    || self.reference_policy.is_some()
                    || !self.commands.is_empty()
                    || vc.target.from >= vc.target.to
                    || vc.target.sample_rate == 0
                    || vc.target.hash == vc.input.hash
                {
                    return Err(Inapplicable);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl Candidate {
    pub fn check(&self, plan: &PerformancePlan) -> Result<(), Status> {
        let s = &plan.snapshot;
        if self.expected_revision != s.revision || self.performance.plan_id != plan.id {
            return Err(Stale);
        }
        if self.performance.route != plan.route
            || self.rate.is_some_and(|r| !(0.7..=1.3).contains(&r))
            || self.match_previous.is_some() && (self.voice.is_some() || self.rate.is_some())
        {
            return Err(Invalid);
        }
        if plan.route == Route::VoiceConversion
            && (self.voice.is_some() || self.rate.is_some() || self.match_previous.is_some())
        {
            return Err(Inapplicable);
        }
        if self.voice.as_ref().is_some_and(|v| *v != plan.voice_id) {
            return Err(Stale);
        }
        if let Some(m) = &self.match_previous {
            if s.transition.source != Source::MatchPrevious {
                return Err(Inapplicable);
            }
            if s.transition
                .previous
                .as_ref()
                .is_none_or(|p| p.block != m.block || p.take != m.take)
            {
                return Err(Stale);
            }
        } else if s.transition.mode == LinkMode::Explicit {
            return Err(Invalid);
        }
        Ok(())
    }
}

impl Accept {
    pub fn check(
        &self,
        plan: &PerformancePlan,
        current: &JobSnapshot,
        can_accept: bool,
    ) -> Result<(), Status> {
        plan.snapshot.check(current)?;
        if self.expected_revision != current.revision || self.plan_id != plan.id {
            return Err(Stale);
        }
        if !self.confirmed || !can_accept {
            return Err(Inapplicable);
        }
        let baseline = current.selected.approved.or(current.selected.active);
        match self.selection {
            Selection::UseFirst
                if baseline.is_none()
                    && self.comparison.is_none()
                    && self.approved_take.is_none()
                    && self.fingerprint.is_none() =>
            {
                Ok(())
            }
            Selection::Approve
                if baseline.is_some()
                    && self.comparison.is_some()
                    && self.fingerprint.is_some()
                    && self.approved_take == baseline =>
            {
                Ok(())
            }
            _ => Err(Inapplicable),
        }
    }
}

impl ScenePlan {
    /// Indices must be scoped to the current chapter, not the entire project.
    pub fn check_transitions(&self, index: impl Fn(&str) -> Option<usize>) -> Result<(), Status> {
        let Some(details) = self.transition_details.as_ref().filter(|list| !list.is_empty()) else {
            return Ok(());
        };
        let first = index(&self.first_block).ok_or(Stale)?;
        let last = index(&self.last_block).ok_or(Stale)?;
        if first > last {
            return Err(Invalid);
        }
        let mut known = BTreeSet::new();
        for id in &self.transitions {
            if id.trim().is_empty() || !known.insert(id.as_str()) {
                return Err(Invalid);
            }
        }
        for detail in details {
            if !known.remove(detail.id.as_str())
                || detail.steps == 0
                || !(0.0..=1.0).contains(&detail.strength)
            {
                return Err(Invalid);
            }
            let from = index(&detail.block_id).ok_or(Stale)?;
            let until = match &detail.until_block {
                Some(id) => index(id).ok_or(Stale)?,
                None => last,
            };
            if !(first..=last).contains(&from) || !(from..=last).contains(&until) {
                return Err(Invalid);
            }
            if detail
                .addressee
                .as_ref()
                .is_some_and(|id| !self.participants.contains(id) && !self.addressees.contains(id))
            {
                return Err(Inapplicable);
            }
        }
        Ok(())
    }
}

/// Private evidence, never a request, project field or deserializable capability.
pub(crate) struct LineReviewEvidence(LineReviewReceipt, Vec<usize>, Vec<[u32; 2]>);

impl std::fmt::Debug for LineReviewEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LineReviewEvidence").finish_non_exhaustive()
    }
}

impl LineReviewEvidence {
    /// Trusted caller verifies sound, consent, reading, pronunciation and alignment first.
    pub(crate) fn from_recognized_review(
        receipt: LineReviewReceipt,
        word_groups: Vec<usize>,
    ) -> Result<Self, Status> {
        if receipt.units.is_empty()
            || !receipt.pronunciation_confirmed
            || receipt.units.len() != word_groups.len()
        {
            return Err(Inapplicable);
        }
        let audio = &receipt.context.audio;
        if audio.from >= audio.to || audio.sample_rate == 0 {
            return Err(Invalid);
        }
        let mut previous: Option<&LineLexicalUnit> = None;
        for unit in &receipt.units {
            let [from, to] = unit.frames;
            if from < audio.from
                || to > audio.to
                || from >= to
                || unit.source[0] >= unit.source[1]
                || unit.transcript[0] >= unit.transcript[1]
                || unit.speech_lang.trim().is_empty()
                || matches!(unit.speech_lang.as_str(), "auto" | "und")
            {
                return Err(Invalid);
            }
            if let Some(last) = previous {
                // An expansion can share a source range; Han units can share an ASR word.
                if (last.source != unit.source && last.source[1] > unit.source[0])
                    || last.transcript[1] > unit.transcript[0]
                    || (last.frames != unit.frames && last.frames[1] > from)
                {
                    return Err(Invalid);
                }
            }
            previous = Some(unit);
        }
        let mut previous = (0, audio.from);
        let mut ends = receipt.units.iter().map(|unit| unit.source[1]).peekable();
        for anchor in &receipt.anchors {
            while ends.peek().is_some_and(|&end| end < anchor.after) {
                ends.next();
            }
            if anchor.after <= previous.0
                || anchor.frame <= previous.1
                || anchor.frame > audio.to
                || ends.peek() != Some(&anchor.after)
            {
                return Err(Invalid);
            }
            previous = (anchor.after, anchor.frame);
        }
        // A separately timed punctuation token breaks adjacency without a lexical unit.
        if receipt.units.windows(2).zip(word_groups.windows(2)).any(|(u, g)| {
            g[0] > g[1] || (g[0] == g[1]) != (u[0].frames == u[1].frames)
        }) {
            return Err(Invalid);
        }
        Ok(Self(receipt, word_groups, Vec::new()))
    }

    #[cfg(test)]
    pub(crate) fn from_server_review(receipt: LineReviewReceipt) -> Result<Self, Status> {
        let mut group = 0;
        let mut previous = None;
        let word_groups = receipt
            .units
            .iter()
            .map(|u| {
                if previous.is_some_and(|f| f != u.frames) {
                    group += 1;
                }
                previous = Some(u.frames);
                group
            })
            .collect();
        Self::from_recognized_review(receipt, word_groups)
    }

    /// Only observations on the bound WAV can provide the pause cores.
    pub(crate) fn with_source_pauses(mut self, cores: &[[u32; 2]]) -> Result<Self, Status> {
        if self.0.anchors.len() != cores.len() {
            return Err(Inapplicable);
        }
        for (anchor, &[a, b]) in self.0.anchors.iter().zip(cores) {
            let units = &self.0.units;
            let i = units
                .partition_point(|u| u.source[1] <= anchor.after)
                .checked_sub(1)
                .ok_or(Inapplicable)?;
            let right = units.get(i + 1).ok_or(Inapplicable)?;
            if units[i].source[1] != anchor.after
                || self.1[i] >= self.1[i + 1]
                || a < units[i].frames[1]
                || b > right.frames[0]
                || !(a..b).contains(&anchor.frame)
            {
                return Err(Inapplicable);
            }
        }
        self.2 = cores.to_vec();
        Ok(self)
    }

    pub(crate) fn source_pause(&self, index: usize) -> Option<[u32; 2]> {
        self.2.get(index).copied()
    }

    pub(crate) fn contains_focus(&self, focus: &Focus) -> bool {
        super::focus_range::covers(
            self.0.units.iter().zip(&self.1)
                .map(|(unit, &word)| (unit.source, unit.frames, word)),
            focus,
            None,
        )
    }

    /// Recheck decoded audio and consent inside the checked write as well.
    pub(crate) fn revalidate(
        &self,
        current: &LineReviewContext,
    ) -> Result<&LineReviewReceipt, Status> {
        if self.0.context == *current {
            Ok(&self.0)
        } else {
            Err(Stale)
        }
    }
}

pub(crate) fn line_language_plan_digest(plan: &LanguagePlan) -> Result<String, Status> {
    let serialized = serde_json::to_string(plan).map_err(|_| Invalid)?;
    Ok(digest(&serialized))
}

impl LineReviewStatus {
    pub fn response_status(self) -> Option<Status> {
        match self {
            Self::Confirmed => None,
            Self::Stale => Some(Stale),
            Self::LexicalMismatch
            | Self::AmbiguousAlignment
            | Self::PronunciationRequired
            | Self::Unavailable => Some(Inapplicable),
        }
    }
}
