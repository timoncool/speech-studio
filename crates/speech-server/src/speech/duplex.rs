//! Private native Live session. The recorder, not the model, owns microphone lifetime.
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use acpp_server::{ControlAck, DuplexCommand, DuplexEvent, DuplexReply, DuplexSession, LiveSpeechEvent,
    ReplyEvent, ReplyReason};

use super::{floor, live::NativeQueue, say::played::NativeFrames};
pub(crate) use super::live::{NativeBlock, NativeOutput};
use crate::engines::duplex::{Reader, Upload};

#[cfg(test)]
mod tests;
mod tools;
mod haru;

#[derive(Default)]
pub(crate) struct Native {
    pub(crate) stop: AtomicBool,
    reserved: AtomicBool,
    finish: AtomicBool,
    mute_epoch: AtomicU64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    haru: Option<haru::Turn>,
    tools: Option<tools::Dispatcher>,
    session: Option<DuplexSession>,
    current: Option<Response>,
    tails: Vec<Tail>,
    expected: Option<DuplexReply>,
    reply_ids: std::collections::VecDeque<String>,
    finishing: bool,
    output: NativeQueue,
    history: Vec<(NativeBlock, String)>,
    echo: Echo,
    closed: bool,
}

struct Tail {
    block: NativeBlock,
    frames: NativeFrames,
    published: u64,
}

struct Response {
    block: NativeBlock,
    floor: Option<haru::Decision>,
    text: String,
    frames: NativeFrames,
    published: u64,
    call: Option<String>,
    seen: std::collections::HashSet<String>,
    pending: Option<tools::Pending>,
    command: Option<DuplexCommand>,
    cut: bool,
    yielded: bool,
    interrupt_confirmed: bool,
    resume_sent: bool,
    ended: bool,
    done: bool,
}

impl State {
    fn event(&mut self, event: DuplexEvent) -> Result<(), String> {
        if self.closed { return Err("session_closed".into()); }
        let (reply, event) = match event {
            DuplexEvent::SessionStarted(session) => {
                if self.session.is_none() { self.session = Some(session); }
                return Ok(());
            }
            DuplexEvent::Reply { reply, event, sample_rate, opening, .. }
                if sample_rate == (if self.haru.is_some() { 24000 } else { 48000 }) => {
                    if self.haru.is_some() {
                        if matches!(event, ReplyEvent::ToolCall { .. } | ReplyEvent::Yield { .. }) {
                            return Err("unsupported_operation".into());
                        }
                        if opening && matches!(event, ReplyEvent::TextDelta(_)) { return Ok(()); }
                    }
                    (reply, event)
                }
            _ => return Err("invalid_output_rate".into()),
        };
        if self.session.as_ref() != Some(&reply.session) { return Ok(()); }
        if event == ReplyEvent::ReplyStarted {
            if self.current.as_ref().is_some_and(|r| !r.done || r.cut && self.expected.as_ref() != Some(&reply))
                || self.expected.as_ref().is_some_and(|expected| expected != &reply)
                || self.reply_ids.contains(&reply.reply_id) {
                return Err("stale_reply".into());
            }
            if let Some(previous) = self.current.take().filter(|r| !r.cut && r.frames.played < r.published) {
                if self.tails.len() >= 256 { return Err("playback_backpressure".into()); }
                self.tails.push(Tail {
                    block: previous.block, frames: previous.frames, published: previous.published,
                });
            }
            // The transport enforces session-wide uniqueness; retain the output queue's replay window.
            if self.reply_ids.len() == 256 { self.reply_ids.pop_front(); }
            self.reply_ids.push_back(reply.reply_id.clone());
            self.expected = None;
            let block = NativeBlock::start(reply);
            self.output.push(&block, NativeOutput::Start)?;
            self.current = Some(Response {
                block, floor: None, text: String::new(), frames: NativeFrames::default(), published: 0,
                call: None, command: None, cut: false, ended: false, done: false,
                yielded: false, interrupt_confirmed: false, resume_sent: false,
                seen: Default::default(), pending: None,
            });
            return Ok(());
        }
        let r = self.current.as_mut().ok_or("missing_reply")?;
        if r.block.reply != reply || r.done { return Ok(()); }
        match event {
            ReplyEvent::AudioEnd { frames } => {
                let expected = if r.cut { r.frames.played } else { r.published };
                if frames != expected { return Err("invalid_output_length".into()); }
                r.ended = true;
                r.floor = None;
                r.call = None;
                r.pending = None;
                if matches!(r.command, Some(DuplexCommand::ToolResult { .. })) { r.command = None; }
            }
            ReplyEvent::ReplyDone(reason) => {
                if !r.ended || r.cut != (reason == ReplyReason::Interrupted) {
                    return Err("invalid_reply_end".into());
                }
                r.done = true;
                let frames = if r.cut { r.frames.played } else { r.published };
                self.output.push(&r.block, NativeOutput::End { frames })?;
                if !r.cut && !r.text.trim().is_empty() {
                    if self.history.len() == 256 { self.history.remove(0); }
                    self.history.push((r.block.clone(), std::mem::take(&mut r.text)));
                }
            }
            _ if r.cut || self.haru.as_ref().is_some_and(|turn| turn.waiting.is_some()) => {}
            ReplyEvent::TextDelta(delta) => {
                r.text.push_str(&delta);
                self.output.push(&r.block, NativeOutput::Text(delta))?;
            }
            ReplyEvent::AudioDelta { frame_index, samples } => {
                if frame_index != r.published { return Err("invalid_output_offset".into()); }
                r.published += samples.len() as u64;
                let pending: u64 = self.tails.iter().map(|tail| tail.published - tail.frames.played).sum();
                if pending + r.published - r.frames.played > if self.haru.is_some() { 24000 * 10 } else { 48000 * 10 } {
                    return Err("playback_backpressure".into());
                }
                self.output.push(&r.block, NativeOutput::Pcm48 { from: frame_index, samples })?;
            }
            ReplyEvent::ToolCall { call_id, name, arguments } => {
                if r.ended || r.call.is_some() || r.command.is_some() || call_id.trim().is_empty()
                    || call_id.len() > 128 || call_id.chars().any(char::is_control)
                    || r.seen.len() >= 128 || !r.seen.insert(call_id.clone()) {
                    return Err("invalid_tool_call".into());
                }
                r.call = Some(call_id);
                if let Some(tools) = &self.tools {
                    r.pending = Some(tools.start(&name, &arguments));
                }
            }
            ReplyEvent::Yield { .. } => {
                r.yielded = true;
                self.interrupt()?;
            }
            ReplyEvent::ReplyStarted => unreachable!(),
        }
        Ok(())
    }

    fn interrupt(&mut self) -> Result<(), String> {
        let r = self.current.as_mut().ok_or("missing_reply")?;
        if r.ended || r.cut { return Err("stale_reply".into()); }
        if self.haru.is_none() { self.output.cut(&r.block, r.frames.played)?; }
        r.cut = true;
        r.call = None;
        r.pending = None;
        r.command = Some(DuplexCommand::InterruptOutput(r.frames.played));
        Ok(())
    }

    fn command(&mut self) -> Option<(DuplexReply, DuplexCommand)> {
        if self.closed { return None; }
        let r = self.current.as_mut()?;
        if self.haru.as_ref().is_some_and(|turn| turn.waiting.is_some()) { return None; }
        let ready = self.haru.as_ref().map_or(r.yielded, |turn| turn.quiet >= 20);
        if ready && r.interrupt_confirmed && r.cut && r.done && !r.resume_sent
            && !self.finishing && self.expected.is_none() && r.command.is_none() {
            r.command = Some(DuplexCommand::ResumeOutput);
        }
        if let Some(result) = r.pending.as_mut().and_then(tools::Pending::poll) {
            r.pending = None;
            let call_id = r.call.take().expect("pending tool belongs to this reply");
            return Some((r.block.reply.clone(), DuplexCommand::ToolResult { call_id, result }));
        }
        let command = r.command.take().or_else(|| {
            (!r.cut && !r.ended && r.frames.played > r.frames.reported)
                .then_some(DuplexCommand::PlayedFrames(r.frames.played))
        })?;
        if command == DuplexCommand::ResumeOutput {
            if self.finishing || r.resume_sent { return None; }
            r.resume_sent = true;
        }
        Some((r.block.reply.clone(), command))
    }

    fn acknowledge(&mut self, command: DuplexCommand, ack: ControlAck) -> Result<(), String> {
        if self.closed { return Err("session_closed".into()); }
        let r = self.current.as_mut().ok_or("missing_reply")?;
        // Resume acknowledges the new reply, before its ReplyStarted reaches this reader.
        if command == DuplexCommand::ResumeOutput {
            if !r.resume_sent || self.expected.is_some() || ack.reply.session != r.block.reply.session
                || ack.reply.reply_id.trim().is_empty() || self.reply_ids.contains(&ack.reply.reply_id)
                || ack.played_frames != 0 || ack.op != "resume_output" || ack.call_id.is_some() {
                return Err("stale_reply".into());
            }
            self.expected = Some(ack.reply);
        } else {
            if ack.reply != r.block.reply { return Err("stale_reply".into()); }
            match command {
                DuplexCommand::PlayedFrames(n) if n == ack.played_frames && ack.op == "played_frames" => r.frames.reported = n,
                DuplexCommand::InterruptOutput(n) if r.cut && !r.interrupt_confirmed && r.command.is_none()
                    && n == r.frames.played && n == ack.played_frames && ack.op == "interrupt_output"
                    && ack.call_id.is_none() => {
                        r.frames.reported = n;
                        r.interrupt_confirmed = true;
                    }
                DuplexCommand::ToolResult { call_id, .. } if ack.op == "tool_result" && ack.call_id.as_ref() == Some(&call_id) => {}
                _ => return Err("invalid_control_ack".into()),
            }
        }
        Ok(())
    }
}

impl Native {
    pub(crate) fn reserve(&self, models: &Path) -> Result<(), String> {
        if self.stop.load(Ordering::Acquire) { return Err(crate::jobs::CANCELLED.into()); }
        floor::allow_native(models)?;
        if self.reserved.swap(true, Ordering::AcqRel) { return Err("busy".into()); }
        Ok(())
    }

    pub(crate) fn cancel(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.detach();
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.output = NativeQueue::default();
        state.current = None;
        state.tails.clear();
        state.closed = true;
    }

    pub(crate) fn finish_input(&self) {
        self.finish.store(true, Ordering::Release);
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.finishing = true;
        state.tools = None;
        if let Some(r) = &mut state.current {
            r.floor = None;
            r.pending = None;
            r.call = None;
            if matches!(r.command, Some(DuplexCommand::ToolResult { .. })) { r.command = None; }
        }
    }

    pub(crate) fn muted(&self) -> bool {
        self.mute_epoch.load(Ordering::Acquire) % 2 == 1
    }

    pub(crate) fn mute(&self, muted: bool) {
        let _guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if self.muted() != muted { self.mute_epoch.fetch_add(1, Ordering::Release); }
    }

    fn active(&self) -> Result<std::sync::MutexGuard<'_, State>, String> {
        let state = self.state.lock().map_err(|_| "live_poisoned")?;
        if self.stop.load(Ordering::Acquire) { return Err(crate::jobs::CANCELLED.into()); }
        Ok(state)
    }

    pub(crate) fn next_output(&self) -> Result<Option<(NativeBlock, NativeOutput)>, String> {
        let mut state = self.active()?;
        let Some((block, mut output)) = state.output.pop() else {
            return if state.closed { Err("session_closed".into()) } else { Ok(None) };
        };
        if let NativeOutput::Pcm48 { samples, .. } = &mut output {
            let duck = if let Some(r) = state.current.as_mut().filter(|r| r.block == block) {
                r.frames.issued += samples.len() as u64;
                r.floor.is_some()
            } else {
                let tail = state.tails.iter_mut().find(|tail| tail.block == block).ok_or("stale_reply")?;
                tail.frames.issued += samples.len() as u64;
                false
            };
            if duck {
                let gain = 10_f64.powf(floor::DUCK_DB / 20.0);
                for sample in samples.iter_mut() {
                    *sample = (f64::from(*sample) * gain).round() as i16;
                }
            }
            if state.haru.is_some() {
                state.echo.remember(samples, 1);
            } else {
                state.echo.reference(samples);
            }
        }
        Ok(Some((block, output)))
    }

    pub(crate) fn history(&self) -> Vec<(NativeBlock, String)> {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).history.clone()
    }

    pub(crate) fn control(&self, block: &NativeBlock, command: DuplexCommand) -> Result<(), String> {
        let mut state = self.active()?;
        let state_closed = state.closed;
        let closed = state_closed || self.finish.load(Ordering::Acquire);
        let resuming = state.expected.is_some();
        if state.haru.is_some() && !matches!(command, DuplexCommand::PlayedFrames(_)) {
            return Err("unsupported_operation".into());
        }
        if let DuplexCommand::PlayedFrames(n) = &command {
            if let Some(index) = state.tails.iter().position(|tail| &tail.block == block) {
                let tail = &mut state.tails[index];
                tail.frames.confirm(*n)?;
                if tail.frames.played == tail.published { state.tails.swap_remove(index); }
                return Ok(());
            }
        }
        let r = state.current.as_mut().filter(|r| &r.block == block).ok_or("stale_reply")?;
        match &command {
            // audio.end closes wire CONTROL, not the player's issued-frame ledger.
            DuplexCommand::PlayedFrames(n) if !r.cut && (!state_closed || r.done) => return r.frames.confirm(*n),
            _ if closed => return Err("session_closed".into()),
            DuplexCommand::InterruptOutput(n) if !r.ended && !r.cut => {
                r.frames.confirm(*n)?;
                return state.interrupt();
            }
            DuplexCommand::ResumeOutput if r.cut && r.done && !resuming && !r.resume_sent && r.command.is_none() => {}
            DuplexCommand::ToolResult { call_id, result } if r.pending.is_none() && r.call.as_ref() == Some(call_id)
                && result.len() <= 4096 && r.command.is_none() => r.call = None,
            _ => return Err("stale_reply".into()),
        }
        r.command = Some(command);
        Ok(())
    }

    pub(crate) fn drive(&self, pid: &str, models: &Path, from: Receiver<Vec<f32>>, rate: u32,
        upload: &Upload<'_>, reader: &mut Reader<'_>) -> Result<(), String> {
        let result = self.stream(models, from, rate, upload, reader, || {
            if crate::listening::recording().as_deref() != Some(pid) || crate::voices::record::rate() != rate {
                return Err("capture_changed".into());
            }
            Ok(())
        });
        if let Some(reply) = &mut self.state.lock().unwrap_or_else(|p| p.into_inner()).current {
            reply.floor = None;
        }
        result
    }

    fn stream(&self, models: &Path, from: Receiver<Vec<f32>>, rate: u32, upload: &Upload<'_>,
        reader: &mut Reader<'_>, mut capture: impl FnMut() -> Result<(), String>) -> Result<(), String> {
        let mut input = Input::new(rate)?;
        if reader.haru {
            input.hz = 24000;
            let turn = haru::Turn::new(floor::mode(models), Duration::from_millis(floor::wait_ms(models)));
            self.active()?.haru = Some(turn);
        }
        {
            let mut state = self.active()?;
            if !reader.haru && !self.finish.load(Ordering::Acquire) {
                state.tools = Some(tools::Dispatcher(crate::app::duplex_tools(models)));
            }
        }
        let mut deadline = Instant::now() + Duration::from_secs(10);
        let mut check_guard = Instant::now();
        let mut finished = false;
        let mut draining = false;
        let mut waiting_for_reply = None;
        loop {
            capture()?;
            if Instant::now() >= check_guard {
                floor::allow_native(models)?;
                check_guard = Instant::now() + Duration::from_secs(1);
            }
            if !finished {
                let command = {
                    let mut state = self.active()?;
                    state.poll_floor()?;
                    if state.haru.as_ref().and_then(|turn| turn.waiting).is_some_and(|at| at.elapsed() >= Duration::from_secs(2)) {
                        return Err("playback_timeout".into());
                    }
                    state.command()
                };
                if let Some((reply, command)) = command {
                    let ack = if matches!(command, DuplexCommand::ToolResult { .. }) {
                        // CONTROL waits for its acknowledgement; PCM upload is independent.
                        std::thread::scope(|scope| {
                            let control = scope.spawn(|| {
                                {
                                    let state = self.active()?;
                                    if self.finish.load(Ordering::Acquire) || state.closed
                                        || !state.current.as_ref().is_some_and(|r| r.block.reply == reply && !r.cut && !r.ended) {
                                        return Ok(None);
                                    }
                                }
                                reader.control(&reply, command.clone()).map(Some)
                            });
                            while !control.is_finished() && !self.finish.load(Ordering::Acquire) {
                                if input.pump(self, &from, |pcm| upload.feed(pcm))? { break; }
                                std::thread::sleep(Duration::from_millis(2));
                            }
                            control.join().map_err(|_| "tool_control_failed")?
                        })?
                    } else if command == DuplexCommand::ResumeOutput {
                        // Detect a disconnected microphone before reopening Amphion output.
                        if !reader.haru && !self.finish.load(Ordering::Acquire) {
                            input.pump(self, &from, |pcm| upload.feed(pcm))?;
                        }
                        if self.finish.load(Ordering::Acquire) { None }
                        else { Some(reader.control(&reply, command.clone())?) }
                    } else {
                        Some(reader.control(&reply, command.clone())?)
                    };
                    if let Some(ack) = ack { self.active()?.acknowledge(command, ack)?; }
                }
                if !draining && self.finish.load(Ordering::Acquire) {
                    self.detach();
                    draining = true;
                    deadline = Instant::now() + Duration::from_secs(10);
                }
                if input.pump(self, &from, |pcm| upload.feed(pcm))? {
                    upload.finish_input()?;
                    finished = true;
                    deadline = Instant::now() + Duration::from_secs(10);
                }
            }
            match reader.next_event(Duration::from_millis(2))? {
                Some(LiveSpeechEvent::Duplex(event)) => self.active()?.event(event)?,
                Some(LiveSpeechEvent::TextDone(_) | LiveSpeechEvent::AudioDone { .. }) => {}
                Some(LiveSpeechEvent::Done) => {
                    let mut state = self.active()?;
                    state.closed = true;
                    if let Some(r) = &mut state.current { r.pending = None; }
                    return Ok(());
                }
                None => {}
                _ => return Err("missing_contract".into()),
            }
            if !draining {
                let state = self.active()?;
                if (reader.haru && state.current.is_none()) || state.expected.is_some()
                    || state.current.as_ref().is_some_and(|reply| reply.cut && !reply.done) {
                    if waiting_for_reply.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(10) {
                        return Err("duplex_timeout".into());
                    }
                } else {
                    waiting_for_reply = None;
                }
            }
            if (draining || self.active()?.session.is_none()) && Instant::now() >= deadline {
                return Err("duplex_timeout".into());
            }
        }
    }
}

// Integrate sample areas in integer ticks so splitting a callback never rounds the clock.
struct Input {
    hz: u32,
    rate: u32,
    phase: u32,
    area: f64,
    epoch: u64,
    pending: Vec<i16>,
    blocked: Option<Instant>,
}

impl Input {
    fn new(rate: u32) -> Result<Self, String> {
        if rate == 0 { return Err("invalid_rate".into()); }
        Ok(Self { hz: 16000, rate, phase: 0, area: 0.0, epoch: 0,
            pending: Vec::new(), blocked: None })
    }

    fn append(&mut self, pcm: &[f32], silent: bool) -> Result<(), String> {
        for &sample in pcm {
            let sample = if silent { 0.0 } else { sample };
            if !sample.is_finite() { return Err("invalid_frame".into()); }
            let mut ticks = self.hz;
            while ticks > 0 {
                let used = ticks.min(self.rate - self.phase);
                self.phase += used;
                self.area += f64::from(sample) * f64::from(used);
                ticks -= used;
                if self.phase == self.rate {
                    self.pending.push((self.area * 32768.0 / f64::from(self.rate)).round() as i16);
                    self.phase = 0;
                    self.area = 0.0;
                }
            }
        }
        Ok(())
    }

    fn pump(&mut self, native: &Native, from: &Receiver<Vec<f32>>,
        feed: impl FnOnce(&[i16]) -> Result<bool, String>) -> Result<bool, String> {
        let mut state = native.active()?;
        let packet = self.hz as usize / 100;
        let epoch = native.mute_epoch.load(Ordering::Acquire);
        if epoch != self.epoch {
            self.pending.fill(0);
            self.area = 0.0;
            // The recorder tap has no timestamps. Never unmute a queued callback.
            while let Ok(pcm) = from.try_recv() {
                if pcm.len() > self.rate as usize || self.pending.len() > 32000 { return Err("capture_backpressure".into()); }
                self.append(&pcm, true)?;
            }
            self.epoch = epoch;
        }
        let mut ended = false;
        while self.pending.len() < packet && self.blocked.is_none() {
            match from.try_recv() {
                Ok(pcm) if pcm.len() <= self.rate as usize => self.append(&pcm, epoch % 2 == 1)?,
                Ok(_) => return Err("invalid_frame".into()),
                Err(TryRecvError::Disconnected) if native.finish.load(Ordering::Acquire) => {
                    ended = true;
                    break;
                }
                Err(TryRecvError::Empty) => return Ok(false),
                Err(TryRecvError::Disconnected) => return Err("capture_disconnected".into()),
            }
        }
        if ended && self.pending.is_empty() { return Ok(true); }
        let count = if self.pending.len() < packet { self.pending.len() }
            else { (self.pending.len() / packet * packet).min(self.hz as usize) };
        let batch = &mut self.pending[..count];
        if self.blocked.is_none() {
            for frame in batch.chunks_mut(packet) { state.echo.reject(frame); }
        }
        if feed(batch)? {
            if state.haru.is_some() { state.heard(batch)?; }
            self.pending.drain(..count);
            self.blocked = None;
        } else if self.blocked.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2) {
            return Err("upload_timeout".into());
        }
        Ok(ended && self.pending.is_empty())
    }
}

#[derive(Default)]
struct Echo {
    recent: Vec<f32>,
    at: Option<Instant>,
    sum: f32,
    phase: u8,
}

// Reject a correlated copy, not every quiet sound during output. Keep the room tail across yield.
impl Echo {
    fn reference(&mut self, samples: &[i16]) {
        self.remember(samples, 3);
    }

    fn remember(&mut self, samples: &[i16], ratio: u8) {
        if self.at.is_some_and(|at| at.elapsed() > Duration::from_secs(1)) {
            self.recent.clear();
            self.sum = 0.0;
            self.phase = 0;
        }
        for &s in samples {
            self.sum += f32::from(s);
            self.phase += 1;
            if self.phase == ratio {
                self.recent.push(self.sum / f32::from(ratio));
                self.phase = 0;
                self.sum = 0.0;
            }
        }
        let excess = self.recent.len().saturating_sub(8000);
        self.recent.drain(..excess);
        self.at = Some(Instant::now());
    }

    fn reject(&self, frame: &mut [i16]) {
        if self.at.is_none_or(|at| at.elapsed() > Duration::from_secs(1)) { return; }
        let energy = frame.iter().step_by(8).map(|&s| f64::from(s).powi(2)).sum::<f64>();
        if energy == 0.0 { return; }
        for reference in self.recent.windows(frame.len()) {
            let mut dot = 0.0;
            let mut power = 0.0;
            for (&mic, &speaker) in frame.iter().zip(reference).step_by(8) {
                dot += f64::from(mic) * f64::from(speaker);
                power += f64::from(speaker).powi(2);
            }
            if dot * dot > 0.95 * energy * power {
                let gain = dot / power;
                let residual = frame.iter().zip(reference)
                    .map(|(&mic, &speaker)| (f64::from(mic) - gain * f64::from(speaker)).powi(2))
                    .sum::<f64>();
                if residual < 0.03 * energy * 8.0 {
                    frame.fill(0);
                    break;
                }
            }
        }
    }
}
