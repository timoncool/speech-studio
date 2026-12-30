use super::*;

#[cfg(test)]
mod tests;

pub(super) struct Turn {
    mode: floor::Mode,
    voiced: usize,
    pub(super) quiet: usize,
    pub(super) waiting: Option<Instant>,
    armed: bool,
}

impl Turn {
    pub(super) fn new(mode: floor::Mode) -> Self {
        Self { mode, voiced: 0, quiet: 0, waiting: None, armed: false }
    }
}

impl State {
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
            if turn.mode == floor::Mode::Never || turn.waiting.is_some() { continue; }
            let Some(reply) = self.current.as_ref().filter(|r| !r.ended && !r.cut
                && r.frames.issued > r.frames.played) else { continue };
            // Native Live has no ASR phrase and no agent authorized to control the player.
            let event = floor::raise("", 0, None, turn.mode);
            if turn.mode == floor::Mode::Agent { floor::decide(event, "stop", true); }
            self.output.cut(&reply.block, reply.frames.played)?;
            turn.waiting = Some(Instant::now());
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
