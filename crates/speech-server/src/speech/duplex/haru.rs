use super::*;

#[cfg(test)]
mod tests;

pub(super) struct Turn {
    mode: floor::Mode,
    wait: Duration,
    voiced: usize,
    pub(super) quiet: usize,
    pub(super) waiting: Option<Instant>,
    armed: bool,
}

impl Turn {
    pub(super) fn new(mode: floor::Mode, wait: Duration) -> Self {
        Self { mode, wait, voiced: 0, quiet: 0, waiting: None, armed: false }
    }
}

pub(super) struct Decision {
    event: u64,
    deadline: Instant,
}

impl Drop for Decision {
    fn drop(&mut self) {
        floor::decide(self.event, "ended", false);
    }
}

impl State {
    pub(super) fn poll_floor(&mut self) -> Result<(), String> {
        let Some(turn) = &mut self.haru else { return Ok(()) };
        let Some(reply) = &mut self.current else { return Ok(()) };
        let Some(pending) = &reply.floor else { return Ok(()) };
        if self.closed || self.finishing || reply.ended || reply.cut || reply.published <= reply.frames.played {
            reply.floor = None;
            return Ok(());
        }
        if Instant::now() >= pending.deadline {
            floor::decide(pending.event, "stop", true);
        }
        let Some(how) = floor::decision(pending.event) else { return Ok(()) };
        reply.floor = None;
        if how == "stop" {
            self.output.cut(&reply.block, reply.frames.played)?;
            turn.waiting = Some(Instant::now());
        }
        Ok(())
    }

    pub(super) fn heard(&mut self, batch: &[i16]) -> Result<(), String> {
        let turn = self.haru.as_mut().ok_or("bad_live_profile")?;
        for frame in batch.chunks_exact(240) {
            let energy: i64 = frame.iter().map(|&s| i64::from(s).pow(2)).sum();
            if energy <= 240 * 328 * 328 {
                turn.voiced = 0;
                turn.quiet += 1;
                if turn.quiet >= 20 { turn.armed = true; }
                continue;
            }
            turn.quiet = 0;
            turn.voiced += 1;
            if !turn.armed || turn.voiced < 6 { continue; }
            turn.armed = false;
            if self.closed || self.finishing || turn.waiting.is_some() { continue; }
            let Some(reply) = self.current.as_mut().filter(|r| !r.ended && !r.cut && r.floor.is_none()
                && r.frames.issued > r.frames.played) else { continue };
            let event = floor::raise("", 0, None, turn.mode);
            match turn.mode {
                floor::Mode::Never => {}
                floor::Mode::Agent => {
                    reply.floor = Some(Decision { event, deadline: Instant::now() + turn.wait });
                }
                floor::Mode::Always => {
                    self.output.cut(&reply.block, reply.frames.played)?;
                    turn.waiting = Some(Instant::now());
                }
            }
        }
        Ok(())
    }
}

impl Native {
    pub(crate) fn cut_receipt(&self, block: &NativeBlock, played: u64) -> Result<(), String> {
        let mut state = self.active()?;
        if state.closed || self.finish.load(Ordering::Acquire)
            || !state.haru.as_ref().is_some_and(|turn| turn.waiting.is_some()) {
            return Err("stale_reply".into());
        }
        let reply = state.current.as_mut().filter(|r| &r.block == block && !r.ended && !r.cut)
            .ok_or("stale_reply")?;
        reply.frames.confirm(played)?;
        state.interrupt()?;
        state.haru.as_mut().unwrap().waiting = None;
        Ok(())
    }
}
