use super::slots;

pub(super) fn register() -> Vec<slots::Registration> {
    // LiveResult::Turn(bool) cannot acknowledge ATD state or distinguish prepare from end.
    // Without a registration LiveProfile reports null / missing_contract.
    Vec::new()
}

// Local policy only: no wire event names or inference from silence or queued TTS.
#[allow(dead_code)]
mod policy {
    use super::slots::Check;
    use serde::Serialize;

    const RATE: usize = 16_000;
    const CHUNK: usize = RATE * 320 / 1000;

    #[derive(Clone, Copy, Serialize)]
    pub struct Limits {
        pub preroll_chunks: u32,
        pub soft_reset_chunks: u32,
        pub hard_reset_chunks: u32,
    }

    impl Default for Limits {
        fn default() -> Self {
            Self { preroll_chunks: 4, soft_reset_chunks: 906, hard_reset_chunks: 2000 }
        }
    }

    #[derive(Serialize)]
    pub struct Request {
        #[serde(flatten)]
        limits: Limits,
        playing: bool,
        reply_spans: String,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Signal { Speech, Backchannel, Pause, Prepare, Resume, Interrupt, End, Quiet }

    #[derive(Debug, PartialEq, Eq)]
    pub enum Action { Listen, Prepare, CancelPreparation, Interrupt, Answer }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Reset { Soft, Hard }

    pub struct Turn {
        generation: u64,
        limits: Limits,
        chunks: u32,
        next: usize,
        speaking: bool,
        preparing: bool,
        in_flight: bool,
        interrupted: bool,
        pending_reset: Option<Reset>,
        closed: bool,
    }

    impl Turn {
        pub fn new(generation: u64, limits: Limits) -> Check<Self> {
            let Limits { preroll_chunks, soft_reset_chunks, hard_reset_chunks } = limits;
            if preroll_chunks > 32 || !(2..=2000).contains(&hard_reset_chunks)
                || soft_reset_chunks <= preroll_chunks || soft_reset_chunks >= hard_reset_chunks
            {
                return Err("invalid_reset_limits");
            }
            Ok(Self {
                generation, limits, chunks: preroll_chunks, next: 0, speaking: false,
                preparing: false, in_flight: false, interrupted: false, pending_reset: None, closed: false,
            })
        }

        // Only the final frame can be short. Spans are confirmed output on the
        // capture clock, in 16 kHz samples; the request uses frame-local seconds.
        pub fn frame(&mut self, pcm: &[f32], last: bool, heard: &[(usize, usize)]) -> Check<Frame> {
            if self.closed || self.in_flight || self.pending_reset.is_some() { return Err("invalid_state"); }
            if pcm.is_empty() || pcm.len() > CHUNK || (!last && pcm.len() != CHUNK)
                || pcm.iter().any(|sample| !sample.is_finite())
            {
                return Err("invalid_frame");
            }
            let end = self.next.checked_add(pcm.len()).ok_or("invalid_frame")?;
            let mut spans = Vec::new();
            let mut previous = 0;
            for &(from, to) in heard {
                if from >= to || from < previous { return Err("invalid_reply_spans"); }
                previous = to;
                let start = from.max(self.next);
                let stop = to.min(end);
                if start < stop {
                    spans.push([(start - self.next) as f64 / RATE as f64, (stop - self.next) as f64 / RATE as f64]);
                }
            }
            let request = Request {
                limits: self.limits, playing: !spans.is_empty(),
                reply_spans: serde_json::to_string(&spans).map_err(|_| "invalid_reply_spans")?,
            };
            self.in_flight = true;
            Ok(Frame { generation: self.generation, from: self.next, samples: pcm.len(), last, request })
        }

        pub fn stop(&mut self) {
            self.closed = true;
            self.preparing = false;
            self.speaking = false;
            self.pending_reset = None;
        }

        pub fn reset_confirmed(&mut self, generation: u64, at: usize, reset: Reset) -> Check<()> {
            if self.closed || generation != self.generation || at != self.next || self.pending_reset != Some(reset) {
                return Err("stale_reset");
            }
            self.chunks = self.limits.preroll_chunks;
            self.pending_reset = None;
            Ok(())
        }

        pub fn confirmed(&mut self, frame: &Frame, signal: Signal, gate_allowed: bool, asr_busy: bool)
            -> Check<(Action, Option<Reset>)>
        {
            if self.closed || !self.in_flight || frame.generation != self.generation || frame.from != self.next
                || self.pending_reset.is_some()
            {
                return Err("stale_frame");
            }
            self.in_flight = false;
            if !frame.request.playing { self.interrupted = false; }
            self.next += frame.samples;
            self.chunks += 1;
            let action = if !gate_allowed || signal == Signal::Backchannel {
                self.speaking = false;
                if std::mem::take(&mut self.preparing) { Action::CancelPreparation } else { Action::Listen }
            } else {
                match signal {
                    Signal::Speech | Signal::Resume | Signal::Interrupt => {
                        self.speaking = true;
                        let prepared = std::mem::take(&mut self.preparing);
                        if signal == Signal::Interrupt && frame.request.playing && !self.interrupted {
                            self.interrupted = true;
                            Action::Interrupt
                        } else if prepared { Action::CancelPreparation } else { Action::Listen }
                    }
                    Signal::Prepare if self.speaking && !self.preparing && !asr_busy && !frame.last => {
                        self.preparing = true;
                        Action::Prepare
                    }
                    Signal::End if self.speaking => {
                        self.speaking = false;
                        let prepared = std::mem::take(&mut self.preparing);
                        if !asr_busy { Action::Answer }
                        else if prepared { Action::CancelPreparation }
                        else { Action::Listen }
                    }
                    _ => Action::Listen,
                }
            };
            if frame.last {
                let prepared = self.preparing;
                self.stop();
                if prepared { return Ok((Action::CancelPreparation, None)); }
            } else if self.chunks >= self.limits.hard_reset_chunks {
                self.pending_reset = Some(Reset::Hard);
            } else if self.chunks >= self.limits.soft_reset_chunks && !self.speaking
                && !frame.request.playing && matches!(signal, Signal::Quiet | Signal::End)
            {
                self.pending_reset = Some(Reset::Soft);
            }
            Ok((action, self.pending_reset))
        }

    }

    pub struct Frame {
        generation: u64,
        from: usize,
        samples: usize,
        last: bool,
        pub request: Request,
    }
}

#[cfg(test)]
mod tests {
    use super::policy::{Action, Limits, Reset, Signal, Turn};
    use super::super::{describe, slots, LiveProfile, ProfileSelection};
    use serde_json::json;

    const PCM: &[f32] = &[0.1; 5120];

    #[test]
    fn no_claim_on_a_foreign_release_or_an_unconfirmed_transport() {
        let mut row = json!({
            "engine":"audio.cpp","family":"fish_atd","model":"fish_atd_q8_0","task":"turn",
            "mode":"streaming","planned_backend":"cpu","backend":"cpu","running":true,
            "usable":true,"available":true,"installed":true,"release_id":"foreign","generation":"g1",
            "request_params":["playing","reply_spans","soft_reset_chunks","hard_reset_chunks","preroll_chunks"]
        });
        describe(std::slice::from_mut(&mut row));
        assert!(row["live_stage"].is_null());
        assert_eq!(row["live_reason"], "missing_contract");
        assert_eq!(row["profile_params"], json!({"session":{},"request":{}}));
        let selection: ProfileSelection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        let routes = [row];
        assert!(slots::resolve::<slots::Live>("fish_atd", &routes, &selection, None).unwrap().is_none());
        let live = LiveProfile::default();
        assert_eq!(live.handler(&routes, &selection.route_id, "turn").err().as_deref(), Some("missing_contract"));
        assert_eq!(live.handler(&routes, &selection.route_id, "asr").err().as_deref(), Some("unsupported_mode"));
    }

    fn step(turn: &mut Turn, signal: Signal) -> (Action, Option<Reset>) {
        let frame = turn.frame(PCM, false, &[]).unwrap();
        turn.confirmed(&frame, signal, true, false).unwrap()
    }

    #[test]
    fn exact_playback_intersections_and_short_tail() {
        let mut turn = Turn::new(1, Limits::default()).unwrap();
        assert!(turn.frame(&PCM[..32], false, &[]).is_err());
        for spans in [vec![(2, 1)], vec![(1, 1)], vec![(1, 8), (7, 9)]] {
            assert!(turn.frame(PCM, false, &spans).is_err());
        }
        let heard = [(1600, 3200), (4800, 5200)];
        let first = turn.frame(PCM, false, &heard).unwrap();
        assert_eq!(serde_json::to_value(&first.request).unwrap(), json!({
            "playing":true, "reply_spans":"[[0.1,0.2],[0.3,0.32]]",
            "preroll_chunks":4,"soft_reset_chunks":906,"hard_reset_chunks":2000
        }));
        assert_eq!(turn.confirmed(&first, Signal::Interrupt, true, false).unwrap().0, Action::Interrupt);
        let last = turn.frame(&PCM[..160], true, &heard).unwrap();
        assert_eq!(serde_json::to_value(&last.request).unwrap()["reply_spans"], "[[0.0,0.005]]");
        assert_eq!(turn.confirmed(&last, Signal::End, true, false).unwrap().0, Action::Answer);
        assert!(turn.frame(PCM, false, &[]).is_err());
    }

    #[test]
    fn pause_prepare_and_backchannel_never_answer() {
        let mut turn = Turn::new(1, Limits::default()).unwrap();
        for (signal, action) in [
            (Signal::Backchannel, Action::Listen), (Signal::End, Action::Listen),
            (Signal::Speech, Action::Listen), (Signal::Pause, Action::Listen),
            (Signal::Prepare, Action::Prepare), (Signal::Resume, Action::CancelPreparation),
            (Signal::Interrupt, Action::Listen), (Signal::End, Action::Answer),
            (Signal::End, Action::Listen),
        ] {
            assert_eq!(step(&mut turn, signal).0, action);
        }
    }

    #[test]
    fn gate_busy_stop_and_generation_fence() {
        let mut turn = Turn::new(1, Limits::default()).unwrap();
        let denied = turn.frame(PCM, false, &[(0, 5120)]).unwrap();
        assert_eq!(turn.confirmed(&denied, Signal::Interrupt, false, false).unwrap().0, Action::Listen);
        step(&mut turn, Signal::Speech);
        let busy = turn.frame(PCM, false, &[]).unwrap();
        assert_eq!(turn.confirmed(&busy, Signal::End, true, true).unwrap().0, Action::Listen);
        assert_eq!(step(&mut turn, Signal::End).0, Action::Listen);
        let mut old = Turn::new(2, Limits::default()).unwrap();
        let late = old.frame(PCM, false, &[]).unwrap();
        old.stop();
        assert!(old.confirmed(&late, Signal::End, true, false).is_err());
        let mut next = Turn::new(3, Limits::default()).unwrap();
        let current = next.frame(PCM, false, &[]).unwrap();
        assert!(next.confirmed(&late, Signal::End, true, false).is_err());
        assert!(next.confirmed(&current, Signal::Speech, true, false).is_ok());
        assert!(next.confirmed(&current, Signal::End, true, false).is_err());
    }

    #[test]
    fn resets_count_preroll_and_wait_for_matching_confirmation() {
        for (preroll_chunks, soft_reset_chunks, hard_reset_chunks) in
            [(0,0,2), (0,1,1), (4,3,4), (0,2,2), (33,40,50), (4,906,2001)]
        {
            assert!(Turn::new(1, Limits { preroll_chunks, soft_reset_chunks, hard_reset_chunks }).is_err());
        }
        let mut turn = Turn::new(1, Limits { preroll_chunks: 4, soft_reset_chunks: 6, hard_reset_chunks: 7 }).unwrap();
        assert_eq!(step(&mut turn, Signal::Quiet).1, None);
        assert_eq!(step(&mut turn, Signal::Quiet).1, Some(Reset::Soft));
        assert!(turn.frame(PCM, false, &[]).is_err());
        assert!(turn.reset_confirmed(1, 10240, Reset::Hard).is_err());
        turn.reset_confirmed(1, 10240, Reset::Soft).unwrap();
        step(&mut turn, Signal::Speech);
        assert_eq!(step(&mut turn, Signal::Pause).1, None);
        assert_eq!(step(&mut turn, Signal::Resume).1, Some(Reset::Hard));
        assert!(turn.reset_confirmed(1, 10240, Reset::Hard).is_err());
        turn.reset_confirmed(1, 25600, Reset::Hard).unwrap();
        assert_eq!(step(&mut turn, Signal::End), (Action::Answer, None));
    }
}
