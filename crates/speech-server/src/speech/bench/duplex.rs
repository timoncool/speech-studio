use super::{json, Deserialize, Path, Value};
use crate::engines::duplex::{self, Reader, Upload};
use acpp_server::{DuplexCommand, DuplexEvent, LiveSpeechEvent, ReplyEvent, ReplyReason};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests {
    include!("duplex/tests.rs");

    #[test]
    fn haru_requires_played_segment_not_tool_or_eof() {
        let mut trace = marks();
        trace.haru = true;
        trace.calls = 0;
        trace.tool = None;
        trace.yielded = None;
        trace.final_before_eof = false;
        for mark in &mut trace.windows { mark.input = mark.input * 3 / 2; }
        let stats = measure(&fixture(), &trace, true);
        assert!(!stats.contains_key("tool_ack_ms"));
        assert_eq!(stats["change_to_cut_ms"], Ok(59.0));
        assert_eq!(stats["change_to_played_ms"], Ok(159.0));
        trace.windows[2].resumed = false;
        assert!(measure(&fixture(), &trace, true)["change_to_played_ms"].is_err());
        trace.windows[2].resumed = true;
        trace.windows[2].played = 510.0;
        assert!(measure(&fixture(), &trace, true)["change_to_played_ms"].is_err());
        trace.windows[2].played = 360.0;
        trace.windows[2].voiced = false;
        assert!(measure(&fixture(), &trace, true)["change_to_played_ms"].is_err());
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    release_id: String,
    correction_ms: usize,
    end_ms: usize,
}

struct Scenario {
    config: Manifest,
    prompt: Vec<i16>,
    correction: Vec<i16>,
}

fn voiced(samples: &[i16]) -> bool {
    let energy: f64 = samples.iter().map(|&x| f64::from(x).powi(2)).sum();
    energy > samples.len() as f64 * 328.0_f64.powi(2)
}

fn scenario(root: &Path) -> Result<Scenario, String> {
    let root = root.canonicalize().map_err(|_| "duplex_missing_root")?;
    let local = |relative: &str| {
        let path = root.join(relative);
        let actual = path.canonicalize().map_err(|e| format!("duplex_fixture {relative}: {}", e.kind()))?;
        if actual != path { return Err("duplex_unsafe_fixture".to_owned()); }
        Ok(actual)
    };
    local("bench")?;
    local("bench/duplex")?;
    let open = |name: &str, limit| {
        let file = std::fs::File::open(local(name)?).map_err(|_| "duplex_fixture_unreadable")?;
        let meta = file.metadata().map_err(|_| "duplex_fixture_metadata")?;
        if !meta.is_file() || meta.len() > limit { return Err("duplex_fixture_size".to_owned()); }
        Ok(file)
    };
    let config: Manifest = serde_json::from_reader(open("bench/duplex/manifest.json", 4096)?)
        .map_err(|_| "duplex_invalid_manifest")?;
    if config.release_id.trim().is_empty() || config.end_ms > 60000 || config.end_ms % 10 != 0
        || config.correction_ms >= config.end_ms || config.correction_ms % 10 != 0 {
        return Err("duplex_invalid_schedule".into());
    }
    let wav = |name| -> Result<Vec<i16>, String> {
        let mut reader = hound::WavReader::new(open(name, 2_000_000)?).map_err(|_| "duplex_invalid_wav")?;
        let spec = reader.spec();
        if spec.channels != 1 || spec.bits_per_sample != 16 || spec.sample_rate != 16000
            || spec.sample_format != hound::SampleFormat::Int || reader.len() > 960000 {
            return Err("duplex_invalid_format".into());
        }
        let pcm = reader.samples::<i16>().collect::<Result<Vec<_>, _>>().map_err(|_| "duplex_invalid_pcm")?;
        if pcm.len() % 160 != 0 || !pcm.chunks(160).any(voiced) {
            return Err("duplex_empty_or_unaligned".into());
        }
        Ok(pcm)
    };
    let prompt = wav("bench/duplex/prompt.wav")?;
    let correction = wav("bench/duplex/correction.wav")?;
    if prompt.len() >= config.correction_ms * 16 || !voiced(&correction[..160])
        || correction.len() >= (config.end_ms - config.correction_ms) * 16 {
        return Err("duplex_invalid_window".into());
    }
    Ok(Scenario { config, prompt, correction })
}

impl Scenario {
    fn packet(&self, at: usize, corrected: bool) -> &[i16] {
        let change = self.config.correction_ms * 16;
        if at < self.prompt.len() {
            &self.prompt[at..at + 160]
        } else if corrected && (change..change + self.correction.len()).contains(&at) {
            &self.correction[at - change..at - change + 160]
        } else {
            &[0; 160]
        }
    }
}

#[derive(Clone, Copy)]
struct Window {
    input: u64,
    received: f64,
    played: f64,
    length: f64,
    end_frame: u64,
    voiced: bool,
    resumed: bool,
}

struct Chunk {
    samples: Vec<i16>,
    offset: usize,
    mark: Window,
}

#[derive(Default)]
struct Player {
    pending: VecDeque<Chunk>,
    delivered: Vec<Window>,
    failed: bool,
    queued: usize,
    peak: usize,
}

fn output(player: Arc<Mutex<Player>>, start: Instant, haru: bool) -> Result<cpal::Stream, String> {
    let device = cpal::default_host().default_output_device().ok_or("no_output_device")?;
    let config = device.default_output_config().map_err(|_| "output_config")?;
    if config.sample_rate() != 48000 || config.sample_format() != cpal::SampleFormat::F32 {
        return Err("need_48khz_float_output".into());
    }
    let channels = usize::from(config.channels());
    let error = player.clone();
    let stream = device.build_output_stream(config.into(), move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
        data.fill(0.0);
        let time = info.timestamp();
        let now = start.elapsed();
        let Ok(mut state) = player.lock() else { return };
        let Some(delay) = time.playback.checked_duration_since(time.callback) else {
            state.failed = true;
            return;
        };
        let mut at = 0;
        while at < data.len() {
            let Some(chunk) = state.pending.front_mut() else { break };
            let count = (chunk.samples.len() - chunk.offset).min((data.len() - at) / channels);
            for &sample in &chunk.samples[chunk.offset..chunk.offset + count] {
                data[at..at + channels].fill(f32::from(sample) / 32768.0);
                at += channels;
            }
            chunk.offset += count;
            let complete = chunk.offset == chunk.samples.len();
            if complete || haru {
                let mut mark = chunk.mark;
                if haru {
                    mark.end_frame -= ((chunk.samples.len() - chunk.offset) / 2) as u64;
                    mark.length = count as f64 / 48.0;
                    mark.voiced &= voiced(&chunk.samples[chunk.offset - count..chunk.offset]);
                }
                mark.played = (now + delay).as_secs_f64() * 1000.0 + (at / channels) as f64 / 48.0;
                state.delivered.push(mark);
                if complete { state.pending.pop_front(); }
            }
            state.queued -= count;
        }
    }, move |_| {
        if let Ok(mut state) = error.lock() { state.failed = true; }
    }, None).map_err(|_| "output_open")?;
    stream.play().map_err(|_| "output_play")?;
    Ok(stream)
}

#[derive(Default)]
struct Trace {
    haru: bool,
    response: Vec<(u64, Vec<i16>)>,
    origin: f64,
    accepted: Vec<f64>,
    windows: Vec<Window>,
    prefix: Vec<i16>,
    confirmed: [u64; 2],
    lost: usize,
    peak: usize,
    growing: bool,
    final_before_eof: bool,
    yielded: Option<f64>,
    cut: Option<f64>,
    tool: Option<(f64, f64, bool)>,
    calls: usize,
    startup: f64,
    elapsed: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operands { left: i32, right: i32 }

fn tool(name: &str, arguments: &str, id: &str, calls: usize) -> Result<String, String> {
    if calls != 1 || name != "bench_sum" || id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)
        || arguments.len() > 128 || !arguments.trim_start().starts_with('{') {
        return Err("duplex_invalid_or_repeated_call".into());
    }
    let args: Operands = serde_json::from_str(arguments).map_err(|_| "duplex_invalid_operands")?;
    Ok(json!({"sum": i64::from(args.left) + i64::from(args.right)}).to_string())
}

fn session(set: &Scenario, corrected: bool, upload: &Upload<'_>, reader: &mut Reader<'_>,
    opened: Instant) -> Result<Trace, String> {
    let haru = reader.haru;
    let mut trace = Trace { haru, ..Trace::default() };
    let player = Arc::new(Mutex::new(Player::default()));
    let lock = || player.lock().map_err(|_| "output_poisoned");
    let clock = Instant::now();
    let _stream = output(player.clone(), clock, haru)?;
    let now = || clock.elapsed().as_secs_f64() * 1000.0;
    loop {
        match reader.next_event(Duration::from_millis(10))? {
            Some(LiveSpeechEvent::Duplex(DuplexEvent::SessionStarted(_))) => break,
            None if now() < 10000.0 => continue,
            _ => return Err("missing_session".into()),
        }
    }
    trace.startup = opened.elapsed().as_secs_f64() * 1000.0;
    let stop = AtomicBool::new(false);
    let packets = std::sync::atomic::AtomicUsize::new(0);
    let origin = now();
    trace.origin = origin;
    std::thread::scope(|scope| {
        let producer = scope.spawn(|| {
            let mut accepted = Vec::new();
            let mut lost = 0;
            for at in (0..set.config.end_ms).step_by(10) {
                let due = origin + at as f64;
                let source = set.packet(at * 16, corrected);
                let mut converted = [0i16; 240];
                let pcm = if haru {
                    for (pair, out) in source.chunks_exact(2).zip(converted.chunks_exact_mut(3)) {
                        out.copy_from_slice(&[pair[0], ((i32::from(pair[0]) + i32::from(pair[1])) / 2) as i16, pair[1]]);
                    }
                    &converted[..]
                } else { source };
                loop {
                    if stop.load(Ordering::Acquire) { return Err("capture_stopped".to_owned()); }
                    let delay = now() - due;
                    if delay >= 10.0 && !haru {
                        lost += 1;
                        break;
                    }
                    if delay > 2000.0 { return Err("upload_timeout".into()); }
                    if delay >= 0.0 && upload.feed(pcm)? {
                        if delay >= 10.0 { lost += 1; }
                        packets.store(at + 10, Ordering::Release);
                        accepted.push(now());
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            Ok((accepted, lost))
        });
        let result = receive(reader, upload, &player, &mut trace, set, &packets, now);
        if result.is_err() { stop.store(true, Ordering::Release); }
        let captured = producer.join().map_err(|_| "capture_failed")?;
        result?;
        (trace.accepted, trace.lost) = captured?;
        Ok::<_, String>(())
    })?;
    let mut state = lock()?;
    trace.peak = state.peak;
    trace.windows = std::mem::take(&mut state.delivered);
    Ok(trace)
}

fn receive(reader: &mut Reader<'_>, upload: &Upload<'_>, player: &Mutex<Player>, trace: &mut Trace,
    set: &Scenario, packets: &std::sync::atomic::AtomicUsize, now: impl Fn() -> f64) -> Result<(), String> {
    let lock = || player.lock().map_err(|_| "output_poisoned");
    let mut target: Option<acpp_server::DuplexReply> = None;
    let mut interrupted = false;
    let mut expected = None;
    let mut resumed = false;
    let mut ended = false;
    let mut finished = false;
    let mut published = 0;
    let eof = trace.origin + set.config.end_ms as f64;
    let mut queue_sample = (trace.origin, 0, 0);
    loop {
        let time = now();
        if time > eof + 10000.0 { return Err("duplex_timeout".into()); }
        let accepted = packets.load(Ordering::Acquire);
        if time >= eof && !finished && (!trace.haru || accepted == set.config.end_ms) {
            upload.finish_input()?;
            finished = true;
        }
        let played = {
            let state = lock()?;
            if state.failed { return Err("output_failed".into()); }
            if time - queue_sample.0 >= 100.0 && !finished {
                let streak = if state.queued > queue_sample.1 { queue_sample.2 + 1 } else { 0 };
                trace.growing |= streak >= 3;
                queue_sample = (time, state.queued, streak);
            }
            state.delivered.iter().rev().find(|w| w.resumed == resumed && w.played <= time)
                .map_or(0, |w| w.end_frame)
        };
        if trace.haru && !finished && !resumed && expected.is_none() {
            if let Some(reply) = &target {
                if !ended && accepted >= set.config.correction_ms + 60 {
                    let (frames, until) = {
                        let mut state = lock()?;
                        state.pending.clear();
                        state.queued = 0;
                        state.delivered.last().map_or((0, 0.0), |w| (w.end_frame, w.played))
                    };
                    if until > now() + 500.0 { return Err("output_delay".into()); }
                    while now() < until { std::thread::sleep(Duration::from_millis(1)); }
                    trace.cut = Some(now());
                    let ack = reader.control(reply, DuplexCommand::InterruptOutput(frames))?;
                    if ack.reply != *reply || ack.op != "interrupt_output" || ack.played_frames != frames {
                        return Err("invalid_cut".into());
                    }
                    trace.confirmed[0] = frames;
                    ended = true;
                }
                if interrupted && accepted >= set.config.correction_ms + set.correction.len() / 16 + 200 {
                    let ack = reader.control(reply, DuplexCommand::ResumeOutput)?;
                    if ack.reply == *reply || ack.reply.session != reply.session || ack.op != "resume_output"
                        || ack.played_frames != 0 { return Err("invalid_resume".into()); }
                    expected = Some(ack.reply);
                }
            }
        }
        let confirmed = &mut trace.confirmed[usize::from(resumed)];
        if !finished && !ended && played > *confirmed {
            let reply = target.as_ref().ok_or("missing_reply")?;
            let ack = reader.control(reply, DuplexCommand::PlayedFrames(played))?;
            if ack.reply != *reply || ack.played_frames != played || ack.op != "played_frames" {
                return Err("invalid_feedback".into());
            }
            *confirmed = played;
        }
        let Some(event) = reader.next_event(Duration::from_millis(1))? else { continue };
        let received = now();
        let (reply, event, input, opening) = match event {
            LiveSpeechEvent::Duplex(DuplexEvent::Reply { reply, event, input_frame, opening, .. }) =>
                (reply, event, input_frame, opening),
            LiveSpeechEvent::Done if finished => break,
            LiveSpeechEvent::TextDone(_) | LiveSpeechEvent::AudioDone { .. } => continue,
            _ => return Err("duplex_incomplete".into()),
        };
        if finished || received >= eof { continue; }
        let step = if trace.haru { 240 } else { 480 };
        let input_ms = if trace.haru { 24 } else { 16 };
        match event {
            ReplyEvent::ReplyStarted => {
                if target.is_some() && expected.take().as_ref() != Some(&reply) {
                    return Err("unexpected_reply".into());
                }
                resumed = target.is_some();
                target = Some(reply);
                published = 0;
                ended = false;
            }
            ReplyEvent::AudioDelta { frame_index, samples } if !ended => {
                if frame_index != published { return Err("output_gap".into()); }
                published += samples.len() as u64;
                let mut state = lock()?;
                state.queued += samples.len() * (480 / step);
                state.peak = state.peak.max(state.queued);
                if state.queued > 48000 * 2 { return Err("output_backpressure".into()); }
                for (i, pcm) in samples.chunks(step).enumerate() {
                    let active = !opening && voiced(pcm);
                    if active && !resumed && received < trace.origin + set.config.correction_ms as f64
                        && input > 0 && input <= set.config.correction_ms as u64 * input_ms && trace.prefix.len() < step * 10 {
                        trace.prefix.extend(pcm.iter().take(step * 10 - trace.prefix.len()).copied());
                    }
                    let mark = Window { input, received, played: 0.0, length: pcm.len() as f64 * 10.0 / step as f64,
                        end_frame: frame_index + (i * step + pcm.len()) as u64, voiced: active, resumed };
                    if trace.haru && active && resumed && input > set.config.correction_ms as u64 * input_ms && trace.response.len() < 2400 {
                        trace.response.push((mark.end_frame, pcm.to_vec()));
                    }
                    let samples = if trace.haru { pcm.iter().flat_map(|&s| [s, s]).collect() } else { pcm.to_vec() };
                    state.pending.push_back(Chunk { samples, offset: 0, mark });
                }
            }
            ReplyEvent::ToolCall { name, arguments, call_id } => {
                trace.calls += 1;
                let result = tool(&name, &arguments, &call_id, trace.calls)?;
                let ack = reader.control(&reply, DuplexCommand::ToolResult { call_id: call_id.clone(), result })?;
                if ack.reply != reply || ack.op != "tool_result" || ack.call_id.as_ref() != Some(&call_id) {
                    return Err("invalid_tool_ack".into());
                }
                if !opening && input > 0 && now() < eof { trace.tool = Some((received, now(), resumed)); }
            }
            ReplyEvent::Yield { .. } if !ended && !resumed => {
                if !opening && input > set.config.correction_ms as u64 * 16 { trace.yielded = Some(received); }
                let (frames, until) = {
                    let mut state = lock()?;
                    state.pending.clear();
                    state.queued = 0;
                    state.delivered.last().map_or((0, 0.0), |w| (w.end_frame, w.played))
                };
                if until > now() + 500.0 { return Err("output_delay".into()); }
                while now() < until { std::thread::sleep(Duration::from_millis(1)); }
                let ack = reader.control(&reply, DuplexCommand::InterruptOutput(frames))?;
                if ack.reply != reply || ack.op != "interrupt_output" || ack.played_frames != frames {
                    return Err("invalid_cut".into());
                }
                trace.confirmed[0] = frames;
                trace.cut = Some(now());
                ended = true;
            }
            ReplyEvent::AudioEnd { .. } => ended = true,
            ReplyEvent::ReplyDone(ReplyReason::Interrupted) if trace.cut.is_some() && !resumed => {
                if trace.haru {
                    interrupted = true;
                    continue;
                }
                let ack = reader.control(&reply, DuplexCommand::ResumeOutput)?;
                if ack.reply == reply || ack.reply.session != reply.session || ack.op != "resume_output" {
                    return Err("invalid_resume".into());
                }
                expected = Some(ack.reply);
            }
            ReplyEvent::ReplyDone(reason) => trace.final_before_eof = reason == ReplyReason::Final,
            _ => {}
        }
    }
    trace.elapsed = now() - trace.origin;
    Ok(())
}

type Measurements = BTreeMap<&'static str, Result<f64, &'static str>>;

fn measure(set: &Scenario, trace: &Trace, corrected: bool) -> Measurements {
    let mut metrics = Measurements::new();
    metrics.insert("startup_ms", Ok(trace.startup));
    metrics.insert("rtf", Ok(trace.elapsed / set.config.end_ms as f64));
    metrics.insert("lost_packets", Ok(trace.lost as f64));
    metrics.insert("peak_queue_ms", Ok(trace.peak as f64 / 48.0));
    metrics.insert("tool_calls", Ok(trace.calls as f64));
    let change = set.config.correction_ms / 10;
    let prompt = set.prompt.chunks(160).position(voiced).expect("validated prompt");
    let packet = if trace.haru { 240 } else { 160 };
    let evidence = if trace.lost != 0 || trace.accepted.len() != set.config.end_ms / 10 {
        Err("input_loss")
    } else if !trace.haru && !trace.final_before_eof {
        Err("incomplete_or_eof")
    } else if trace.growing || trace.peak > 48000 / 2 {
        Err("queue_backlog")
    } else {
        Ok(())
    };
    let valid = |w: &&Window| {
        w.voiced && w.input > (prompt * packet) as u64 && w.input <= (trace.accepted.len() * packet) as u64
            && w.end_frame <= trace.confirmed[usize::from(w.resumed)]
            && trace.accepted.get(((w.input - 1) / packet as u64) as usize).is_some_and(|&at| at <= w.received)
    };
    metrics.insert("capture_to_accept_ms", evidence.map(|_| trace.accepted[prompt] - trace.origin - (prompt * 10) as f64));
    let first = evidence.and_then(|_| trace.windows.iter().filter(valid)
        .find(|w| !w.resumed && w.played <= trace.accepted[change])
        .ok_or("no_confirmed_preamble"));
    metrics.insert("accept_to_output_ms", first.map(|w| w.received - trace.accepted[prompt]));
    metrics.insert("output_to_played_ms", first.map(|w| w.played - w.received));
    metrics.insert("accept_to_played_ms", first.map(|w| w.played - trace.accepted[prompt]));
    metrics.insert("capture_to_played_ms", first.map(|w| w.played - trace.origin - (prompt * 10) as f64));
    let active = first.and_then(|_| trace.windows.iter().filter(valid).find(|w| !w.resumed
        && w.played <= trace.accepted[change] && w.played >= trace.accepted[change] - 100.0)
        .ok_or("not_mid_answer"));
    if trace.haru {
        metrics.remove("tool_calls");
        let cut = active.and_then(|_| trace.cut.filter(|&at| at >= trace.accepted[change]).ok_or("missing_cut"));
        metrics.insert("change_to_cut_ms", cut.map(|at| at - trace.accepted[change]));
        let overlap = active.and_then(|_| trace.windows.iter().filter(valid).find(|w| !w.resumed
            && w.played >= trace.accepted[change]).ok_or("no_overlap"));
        metrics.insert("overlap_ms", overlap.map(|w| w.played - trace.accepted[change]));
        let fresh = cut.and_then(|at| trace.windows.iter().filter(valid).find(|w| w.resumed
            && w.input > (change * packet) as u64 && w.received > at
            && w.played < trace.origin + set.config.end_ms as f64).ok_or("no_resumed_audio"));
        metrics.insert("change_to_played_ms", fresh.map(|w| w.played - trace.accepted[change]));
        return metrics;
    }
    let after = active.and_then(|_| trace.windows.iter().filter(valid)
        .find(|w| w.input > (change * 160) as u64).ok_or("no_fresh_output"));
    metrics.insert("change_to_played_ms", after.map(|w| w.played - trace.accepted[change]));
    let call = evidence.and_then(|_| trace.tool.filter(|_| trace.calls == 1).ok_or("no_tool_ack"));
    metrics.insert("tool_ack_ms", call.map(|(at, ack, _)| ack - at));
    metrics.insert("tool_to_played_ms", call.and_then(|(_, ack, resumed)| trace.windows.iter().filter(valid)
        .find(|w| w.resumed == resumed && w.received > ack).map(|w| w.played - ack).ok_or("no_tool_followup")));
    if corrected {
        let interruption = active.and_then(|_| trace.yielded.zip(trace.cut)
            .filter(|&(at, cut)| at >= trace.accepted[change] && cut >= at).ok_or("no_yield_ack"));
        metrics.insert("change_to_yield_ms", interruption.map(|(at, _)| at - trace.accepted[change]));
        metrics.insert("yield_to_cut_ms", interruption.map(|(at, cut)| cut - at));
        metrics.insert("yield_to_reply_ms", interruption.and_then(|(at, cut)| trace.windows.iter().filter(valid)
            .find(|w| w.resumed && w.received > cut && w.input > (change * 160) as u64)
            .map(|w| w.played - at).ok_or("no_resumed_audio")));
        let overlap = active.and_then(|_| {
            if trace.windows.iter().any(|w| !w.resumed && w.voiced && w.input > (change * 160) as u64
                && w.end_frame > trace.confirmed[0]) {
                return Err("unconfirmed_playback");
            }
            let mut total = 0.0;
            let mut last = 0.0_f64;
            for w in trace.windows.iter().filter(valid).filter(|w| !w.resumed && w.input > (change * 160) as u64) {
                let from = (w.played - w.length).max(last);
                last = last.max(w.played);
                for (index, packet) in set.correction.chunks(160).enumerate() {
                    let at = trace.origin + ((change + index) * 10) as f64;
                    if at >= w.played { break; }
                    if at + 10.0 > from && voiced(packet) {
                        total += (w.played.min(at + 10.0) - from.max(at)).max(0.0);
                    }
                }
            }
            Ok(total)
        });
        metrics.insert("overlapping_voiced_ms", overlap);
    }
    metrics
}

fn summary(name: &str, samples: impl Iterator<Item = Result<f64, &'static str>>) -> Value {
    let mut values = Vec::new();
    let mut missing = BTreeMap::new();
    for sample in samples {
        match sample {
            Ok(v) => values.push(v),
            Err(reason) => *missing.entry(reason).or_insert(0usize) += 1,
        }
    }
    values.sort_by(f64::total_cmp);
    let quantile = |q: f64| values.get((values.len().saturating_sub(1) as f64 * q).round() as usize);
    let unit = if name.ends_with("_ms") { "ms" } else if name == "rtf" { "ratio" } else { "count" };
    json!({"unit":unit, "n":values.len(), "missing":missing, "p50":quantile(0.5),
        "p95":quantile(0.95), "max":values.last(), "small_n":values.len() < 20})
}

pub(super) fn run(root: &Path, models: &Path, rounds: usize) -> Result<Value, String> {
    if rounds > 10 { return Err("duplex_rounds_limit".into()); }
    let set = scenario(root)?;
    if crate::model_storage::sessions(root).selected_release("haru", "q8_0").as_deref()
        != Some(set.config.release_id.as_str()) { return Err("missing_release".into()); }
    let haru = true;
    let build = if haru { duplex::haru_build(models)? } else { speech_setup::build::build() };
    let mut series = BTreeMap::<&str, Vec<Measurements>>::new();
    let mut pairs = Vec::new();
    let mut interruptions = 0;
    let mut overlaps = 0;
    let mut tool_reactions = 0;
    for round in 0..rounds {
        let mut prefix = None;
        let mut baseline = None;
        let mut control = Vec::new();
        for (arm, corrected) in [("A", false), ("B", true)] {
            let opened = Instant::now();
            let mut local_failure = None;
            let outcome = duplex::run(root, models, build, Some(&set.config.release_id), &AtomicBool::new(false),
                |upload, reader| session(&set, corrected, upload, reader, opened).inspect_err(|error| {
                    if matches!(error.as_str(), "no_output_device" | "output_config" | "need_48khz_float_output"
                        | "output_open" | "output_play" | "output_failed" | "output_delay" | "output_backpressure"
                        | "duplex_invalid_or_repeated_call" | "duplex_invalid_operands" | "duplex_timeout"
                        | "duplex_incomplete" | "invalid_feedback" | "invalid_tool_ack" | "invalid_cut"
                        | "invalid_resume" | "output_gap" | "missing_session" | "unexpected_reply") {
                        local_failure = Some(error.clone());
                    }
                }));
            if let Some(error) = local_failure { return Err(error); }
            let trace = outcome.result.ok_or_else(|| format!("duplex_backend: {}",
                outcome.reason_code.unwrap_or("missing_outcome")))?;
            let metrics = measure(&set, &trace, corrected);
            let latency = metrics["change_to_played_ms"];
            if haru {
                let before_eof = trace.windows.iter().rev().find(|w| w.resumed
                    && w.played < trace.origin + set.config.end_ms as f64).map_or(0, |w| w.end_frame);
                let heard: Vec<_> = trace.response.iter().filter(|(end, _)| *end <= trace.confirmed[1].min(before_eof))
                    .flat_map(|(_, samples)| samples.iter().copied()).take(2400).collect();
                if corrected {
                    interruptions += usize::from(metrics["change_to_cut_ms"].is_ok());
                    overlaps += usize::from(metrics["overlap_ms"].is_ok());
                    pairs.push(if trace.prefix.len() != 2400 || prefix.as_ref() != Some(&trace.prefix) {
                        Err("unmatched_preamble")
                    } else if heard.len() != 2400 || control.len() != 2400 || heard == control {
                        Err("no_distinct_response")
                    } else {
                        latency.and_then(|b| baseline.ok_or("missing_control").map(|a: f64| b - a))
                    });
                } else {
                    control = heard;
                    baseline = latency.ok();
                    prefix = Some(trace.prefix);
                }
            } else if corrected {
                interruptions += usize::from(metrics["yield_to_reply_ms"].is_ok());
                overlaps += usize::from(metrics["overlapping_voiced_ms"].is_ok_and(|ms| ms > 0.0));
                tool_reactions += usize::from(metrics["tool_to_played_ms"].is_ok());
                let delta = if trace.prefix.len() != 4800 || prefix.as_ref() != Some(&trace.prefix) {
                    Err("unmatched_preamble")
                } else {
                    latency.and_then(|b| baseline.ok_or("missing_control").map(|a: f64| b - a))
                };
                pairs.push(delta);
            } else {
                baseline = latency.ok();
                prefix = Some(trace.prefix);
            }
            let phase = if round == 0 && !corrected { "cold_first" } else { "warm_repeat" };
            series.entry(phase).or_default().push(metrics.clone());
            series.entry(arm).or_default().push(metrics);
        }
    }
    let mut results = json!({});
    for (name, rows) in series {
        let mut group = json!({});
        let names: std::collections::BTreeSet<_> = rows.iter().flat_map(|row| row.keys().copied()).collect();
        for metric in names {
            group[metric] = summary(metric, rows.iter().filter_map(|row| row.get(metric).copied()));
        }
        results[name] = group;
    }
    let complete = pairs.iter().all(Result::is_ok) && interruptions == rounds && (haru || tool_reactions == rounds) && overlaps == rounds;
    let release = Sha256::digest(set.config.release_id.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>();
    Ok(json!({
        "status":if complete { "paired" } else { "inconclusive" },
        "profile":duplex::HARU, "backend":format!("{build:?}"), "rounds":rounds,
        "release_sha256":release, "interruptions":interruptions, "tool_reactions":if haru { json!("unsupported") } else { json!(tool_reactions) },
        "input_hz":if haru { 24000 } else { 16000 }, "output_hz":if haru { 24000 } else { 48000 }, "packet_ms":10, "correction_ms":set.config.correction_ms,
        "end_ms":set.config.end_ms, "seed":null, "memory_bytes":null,
        "russian_causality":"requires_listening", "series":results,
        "paired_change_to_played_delta_ms":summary("delta_ms", pairs.into_iter())
    }))
}
