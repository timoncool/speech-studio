use std::{ops::Range, path::Path};

use super::{
    jobs::{self, Placer, SpeechPaths, VoiceClip, SR},
    project::{self, Block, SpeechProject, Take},
};

pub(super) fn seconds(samples: usize) -> f64 {
    samples as f64 / SR as f64
}

pub(super) fn take_path(
    p: &SpeechPaths,
    pid: &str,
    take: &Take,
) -> Result<std::path::PathBuf, String> {
    if !super::naming::safe_file(&take.file) || take.file.contains(':') {
        return Err(t!("director-review-changed"));
    }
    Ok(jobs::takes_dir(p, pid).join(&take.file))
}

pub(super) struct Clip<'a> {
    pub block: &'a Block,
    pub take: &'a Take,
    pub chapter: usize,
    pub sequence: usize,
    pub start: usize,
    pub len: usize,
    pub cut: Option<usize>,
    pub words: Vec<(String, f64, f64)>,
    breath: Option<(usize, Vec<f32>)>,
}

impl Clip<'_> {
    pub fn end(&self) -> usize {
        self.cut.unwrap_or(self.start + self.len)
    }

    fn audible_end(&self) -> usize {
        self.cut.map_or(self.end(), |cut| {
            (cut + jobs::CUT_FADE).min(self.start + self.len)
        })
    }
}

pub(super) struct Montage<'a> {
    pub clips: Vec<Clip<'a>>,
    pub end: usize,
    complex: Vec<Range<usize>>,
}

pub(super) fn build<'a>(
    p: &SpeechPaths,
    pid: &str,
    project: &'a SpeechProject,
    chosen: Option<(&str, &'a Take)>,
    scratch: &Path,
) -> Result<Montage<'a>, String> {
    let mut placer = Placer::new(project, SR);
    let mut clips: Vec<Clip<'a>> = Vec::new();
    let mut sequence = 0;
    let mut end = 0;
    for (chapter, section) in project.chapters.iter().enumerate() {
        for block in section
            .blocks
            .iter()
            .filter(|b| !b.hidden && !project::says_nothing_in(project, b))
        {
            crate::jobs::check_cancelled()?;
            sequence += 1;
            let take = chosen
                .filter(|(id, _)| *id == block.id)
                .map(|(_, take)| take)
                .or_else(|| block.takes.iter().find(|take| Some(take.n) == block.active));
            let Some(take) = take else { continue };
            let src = take_path(p, pid, take)?;
            if !src.is_file() {
                continue;
            }
            let VoiceClip { samples, words } =
                jobs::voice_clip(project, block, take, &src, scratch)
                    .map_err(|err| format!("{}: {err}", block.id))?;
            let start = placer.place(block, take.fit_lead, samples.len());
            if let Some(left) = clips
                .last_mut()
                .filter(|left| block.cut_previous && start > left.start && start < left.end())
            {
                left.cut = Some(start);
            }
            let breath = jobs::planned_breath(
                project.settings.breaths,
                clips.last().map(Clip::end),
                start,
                clips.len(),
                &samples,
            );
            end = end.max(start + samples.len());
            clips.push(Clip {
                block,
                take,
                chapter,
                sequence,
                start,
                len: samples.len(),
                cut: None,
                words,
                breath,
            });
        }
    }
    if let Some(pause) = clips.last().and_then(|clip| clip.block.pause_ms) {
        end += (SR as i64 * pause.max(0) / 1000) as usize;
    }
    let complex = overlap_ranges(&clips);
    Ok(Montage {
        clips,
        end,
        complex,
    })
}

fn overlap_ranges(clips: &[Clip<'_>]) -> Vec<Range<usize>> {
    let mut edges = std::collections::BTreeMap::new();
    for clip in clips.iter().filter(|clip| clip.len > 0) {
        *edges.entry(clip.start).or_insert(0) += 1;
        *edges.entry(clip.audible_end()).or_insert(0) -= 1;
    }
    let mut ranges = Vec::new();
    let mut count = 0;
    let mut begin = 0;
    for (time, change) in edges {
        let next = count + change;
        if count < 3 && next >= 3 {
            begin = time;
        }
        if count >= 3 && next < 3 {
            ranges.push(begin..time);
        }
        count = next;
    }
    ranges
}

fn mix_window(
    output: &mut [f32],
    window: &Range<usize>,
    start: usize,
    input: &[f32],
    sign: impl Fn(usize) -> f32,
) {
    let from = window.start.max(start);
    let to = window.end.min(start + input.len());
    for sample in from..to {
        output[sample - window.start] += input[sample - start] * sign(sample);
    }
}

impl Montage<'_> {
    pub fn around(&self, center: usize) -> Range<usize> {
        let margin = 2 * SR as usize;
        center.saturating_sub(margin)..(center + margin).min(self.end)
    }

    pub fn complex_at(&self, range: Range<usize>) -> bool {
        let first = self.complex.partition_point(|span| span.end <= range.start);
        self.complex
            .get(first)
            .is_some_and(|span| span.start < range.end)
    }

    pub fn render(
        &self,
        p: &SpeechPaths,
        pid: &str,
        project: &SpeechProject,
        window: Range<usize>,
        scratch: &Path,
    ) -> Result<Vec<f32>, String> {
        let mut output = vec![0.0; window.len()];
        let mut tail: Option<(usize, usize, Vec<f32>)> = None;
        for clip in &self.clips {
            if let Some((start, cut, samples)) = tail.take() {
                mix_window(&mut output, &window, start, &samples, |n| {
                    if n >= cut {
                        -jobs::cut_removed(n - cut)
                    } else {
                        0.0
                    }
                });
            }
            if let Some((start, samples)) = &clip.breath {
                mix_window(&mut output, &window, *start, samples, |_| 1.0);
            }
            if clip.start >= window.end || clip.start + clip.len <= window.start {
                continue;
            }
            crate::jobs::check_cancelled()?;
            let source = take_path(p, pid, clip.take)?;
            let voice = jobs::voice_clip(project, clip.block, clip.take, &source, scratch)?;
            if voice.samples.len() != clip.len {
                return Err(t!("director-review-changed"));
            }
            mix_window(&mut output, &window, clip.start, &voice.samples, |_| 1.0);
            tail = clip.cut.map(|cut| (clip.start, cut, voice.samples));
        }
        Ok(output)
    }
}
