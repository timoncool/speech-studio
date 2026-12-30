use super::*;
use serde::Deserialize;

impl Api10 {
    // The function pointers never outlive Runtime::_library. The caller attests
    // the binary before any symbol (including the version probe) can run.
    pub(super) unsafe fn resolve(library: &Library) -> Result<Self, String> {
        macro_rules! symbol {
            ($name:ident) => {{
                const NAME: &str = concat!("tinyasr_", stringify!($name));
                *unsafe { library.get(NAME.as_bytes()) }.map_err(|error| format!("{NAME}: {error}"))?
            }};
        }
        Ok(Self {
            version: symbol!(version),
            load: symbol!(load),
            free: symbol!(free),
            lang_count: symbol!(lang_count),
            lang: symbol!(lang),
            set_threads: symbol!(set_threads),
            file_new: symbol!(file_new),
            file_push: symbol!(file_push),
            file_next: symbol!(file_next),
            file_position: symbol!(file_position),
            file_finish: symbol!(file_finish),
            file_free: symbol!(file_free),
            session_new: symbol!(session_new),
            session_push: symbol!(session_push),
            session_finish: symbol!(session_finish),
            session_free: symbol!(session_free),
        })
    }
}

#[derive(Deserialize)]
pub(super) struct Word {
    text: String,
    start: f64,
    end: f64,
    #[serde(default)]
    pub(super) join: bool,
}

// API 10 times words and positions in 40 ms frames (session::FR).
// The final frame is zero-padded even when the WAV ends partway through it.
const FRAME: u64 = 640;

fn padded_end(samples: u64) -> f64 {
    samples.div_ceil(FRAME) as f64 * FRAME as f64 / 16_000.0
}

pub(super) fn words(raw: Vec<Word>, turn: std::ops::Range<u64>) -> Result<Vec<dub_asr::Word>, &'static str> {
    let mut result: Vec<dub_asr::Word> = Vec::with_capacity(raw.len());
    let offset = turn.start as f64 / 16_000.0;
    let limit = turn.end as f64 / 16_000.0;
    let mut previous = 0.0;
    for word in raw {
        if !word.start.is_finite() || !word.end.is_finite() || word.text.trim().is_empty()
            || word.start < previous || word.end < word.start || word.start > limit || word.end > padded_end(turn.end) {
            return Err("invalid_segment");
        }
        previous = word.start;
        // The native clock continues through voice-gate boundaries. A delayed
        // commit from a previous speaker must never enter the current turn.
        if word.start < offset { continue; }
        if word.join {
            if let Some(last) = result.last_mut() {
                last.word.push_str(&word.text);
                last.end = last.end.max(word.end.min(limit) - offset);
                continue;
            }
        }
        result.push(dub_asr::Word {
            word: word.text, start: word.start - offset, end: word.end.min(limit) - offset,
        });
    }
    Ok(result)
}

pub(super) fn text(words: &[dub_asr::Word]) -> String {
    dub_asr::join_text(words.iter().map(|word| word.word.as_str()))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(super) enum Event {
    Partial { open: Vec<Word>, tail: Vec<Word> },
    Commit { words: Vec<Word> },
    Replace { words: Vec<Word> },
    Eou { at: f64, p: f64 },
}

pub(super) fn decode(events: Vec<Value>, turn: std::ops::Range<u64>) -> Result<Vec<LiveEvent>, &'static str> {
    events.into_iter().map(|event| {
        match serde_json::from_value(event).map_err(|_| "invalid_event")? {
            Event::Partial { mut open, tail } => {
                open.extend(tail);
                let current = words(open, turn.clone())?;
                Ok(LiveEvent::Partial { open: text(&current), tail: String::new() })
            }
            Event::Commit { words: raw } => Ok(LiveEvent::Commit(words(raw, turn.clone())?)),
            Event::Replace { words: raw } => Ok(LiveEvent::Replace(words(raw, 0..turn.end)?)),
            Event::Eou { at, p } if at.is_finite() && at >= 0.0 && (0.0..=1.0).contains(&p) =>
                Ok(LiveEvent::Eou),
            Event::Eou { .. } => Err("invalid_event"),
        }
    }).collect()
}

pub(super) struct NativeFile<'a> {
    file: NonNull<File>,
    api: &'a Api10,
    fed: usize,
    progress: usize,
    finished: bool,
}

impl<'a> NativeFile<'a> {
    pub(super) fn open(api: &'a Api10, models: NonNull<Models>, language: &str) -> Result<Self, &'static str> {
        let lang = CString::new(language).map_err(|_| "invalid_language")?;
        let mut error = [0u8; 512];
        let raw = unsafe {
            (api.file_new)(models.as_ptr(), lang.as_ptr(), 0, error.as_mut_ptr().cast(), error.len())
        };
        let file = NonNull::new(raw).ok_or_else(|| {
            tracing::error!("{}", native_error("tinyasr_file_new", &error));
            "recognition_failed"
        })?;
        Ok(Self { file, api, fed: 0, progress: 0, finished: false })
    }
}

impl Drop for NativeFile<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.file_free)(self.file.as_ptr()) };
    }
}

impl File10 for NativeFile<'_> {
    fn file_push(&mut self, samples: &[f32]) -> Result<(), &'static str> {
        if self.finished { return Err("session_closed"); }
        if samples.is_empty() || !samples.iter().all(|s| (-1.0..=1.0).contains(s)) {
            return Err("invalid_audio");
        }
        self.fed = self.fed.checked_add(samples.len()).ok_or("invalid_progress")?;
        unsafe { (self.api.file_push)(self.file.as_ptr(), samples.as_ptr(), samples.len()) };
        Ok(())
    }

    fn file_finish(&mut self) -> Result<(), &'static str> {
        if self.finished { return Err("session_closed"); }
        self.finished = true;
        unsafe { (self.api.file_finish)(self.file.as_ptr()) };
        Ok(())
    }

    fn file_next(&mut self) -> Result<Option<FileEvent>, &'static str> {
        loop {
            let position = unsafe { (self.api.file_position)(self.file.as_ptr()) };
            // Compare in native precision before converting seconds to samples.
            if !position.is_finite() || position < 0.0 || position > padded_end(self.fed as u64) as f32 {
                return Err("invalid_progress");
            }
            let sample = ((f64::from(position) * 16_000.0).round() as usize).min(self.fed);
            if sample < self.progress { return Err("invalid_progress"); }
            if sample > self.progress {
                self.progress = sample;
                return Ok(Some(FileEvent::Progress(sample)));
            }
            let raw = unsafe { (self.api.file_next)(self.file.as_ptr()) };
            if raw.is_null() { return Ok(None); }
            // Copy all words before calling even file_position on this object.
            let json = unsafe { CStr::from_ptr(raw) }.to_bytes();
            let piece = serde_json::from_slice(json).map_err(|_| "invalid_segment")?;
            let words = words(piece, 0..self.fed as u64)?;
            let Some(first) = words.first() else { continue };
            let start = first.start;
            let end = words.iter().map(|word| word.end).fold(start, f64::max);
            if start >= end { return Err("invalid_segment"); }
            return Ok(Some(FileEvent::FullContext(dub_asr::Segment {
                start, end, text: text(&words), words,
            })));
        }
    }
}

impl Recognition<'_> {
    // A Studio gate can close before the ASR's own pause detector commits.
    // Recheck only this turn with the same loaded model, never seal a partial.
    pub(crate) fn full_context(&self, language: &str, pcm: &[f32]) -> Result<Vec<dub_asr::Segment>, &'static str> {
        let mut file = NativeFile::open(self.api, self.models, language)?;
        let mut segments = Vec::new();
        let mut drain = |file: &mut NativeFile<'_>| -> Result<(), &'static str> {
            while let Some(event) = file.file_next()? {
                if let FileEvent::FullContext(segment) = event {
                    segments.push(segment);
                }
            }
            Ok(())
        };
        for chunk in pcm.chunks(16_000) {
            file.file_push(chunk)?;
            drain(&mut file)?;
        }
        file.file_finish()?;
        drain(&mut file)?;
        Ok(segments)
    }
}
