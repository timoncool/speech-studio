use super::{json, spell, wavio, Failure, Value, CAPTURE, MODEL};
use crate::engines::tinyasr::{dictation::Parts, Choice};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc::{self, Receiver, Sender}, Arc};

type Reply = Result<Value, Failure>;

struct Request {
    snapshot: (Vec<f32>, u32),
    finish: bool,
    reply: Sender<Reply>,
}

pub(super) struct Stream(Sender<Request>, Arc<AtomicBool>);

impl Drop for Stream {
    fn drop(&mut self) {
        // Cancellation or expiry can arrive while audio.cpp is still handling a draft.
        self.1.store(true, Ordering::Release);
    }
}

struct Worker {
    ready: Sender<()>,
    requests: Receiver<Request>,
    cancelled: Arc<AtomicBool>,
}

impl Stream {
    pub(super) fn open(
        choice: Choice,
        selected: impl Fn() -> bool + Send + 'static,
        names: Vec<String>,
    ) -> Result<Self, Failure> {
        Self::spawn(move |worker| {
            let check = || {
                if !selected() { return Err(MODEL); }
                choice.confirm().map_err(|_| MODEL)
            };
            let mut session = choice.open().and_then(|runtime| runtime.into_session(choice.language()))
                .map_err(|_| MODEL)?;
            let cancelled = worker.cancelled.clone();
            check()?;
            worker.serve(names, |pcm, finish| {
                check()?;
                let events = session.dictate(pcm, finish, &|| cancelled.load(Ordering::Acquire))
                    .map_err(|_| MODEL)?;
                check()?;
                Ok(events)
            });
            Ok(())
        })
    }

    // Dropping the only sender on cancel, failed mic open or expiry ends the worker.
    fn spawn(run: impl FnOnce(Worker) -> Result<(), Failure> + Send + 'static) -> Result<Self, Failure> {
        let (ready, started) = mpsc::channel();
        let (sender, requests) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        std::thread::Builder::new().name("speech-dictation".into()).spawn(move || {
            // A failed open disconnects started before the microphone can be acquired.
            let _ = run(Worker { ready, requests, cancelled });
        }).map_err(|_| MODEL)?;
        started.recv().map_err(|_| MODEL)?;
        Ok(Self(sender, stop))
    }

    pub(super) fn submit(&self, snapshot: (Vec<f32>, u32), finish: bool) -> Result<Receiver<Reply>, Failure> {
        let (reply, result) = mpsc::channel();
        self.0.send(Request { snapshot, finish, reply }).map_err(|_| MODEL)?;
        Ok(result)
    }
}

impl Worker {
    fn serve(self, names: Vec<String>, mut decode: impl FnMut(&[f32], bool) -> Result<Vec<Value>, Failure>) {
        if self.ready.send(()).is_err() { return; }
        let mut cursor = Cursor::default();
        let mut parts = Parts::default();
        for Request { snapshot: (audio, rate), finish, reply } in self.requests {
            let response = cursor.advance(&audio, rate, finish).and_then(|pcm| {
                let events = decode(&pcm, finish)?;
                parts.apply(events, cursor.sent as u64).map_err(|_| MODEL)?;
                Ok(render(&parts, &names, finish))
            });
            let stop = finish || response.is_err();
            if reply.send(response).is_err() || stop { break; }
        }
    }
}

#[derive(Default)]
struct Cursor {
    rate: u32,
    seen: usize,
    sent: usize,
}

impl Cursor {
    fn advance(&mut self, audio: &[f32], rate: u32, finish: bool) -> Result<Vec<f32>, Failure> {
        if rate == 0 || (self.rate != 0 && self.rate != rate) || audio.len() < self.seen {
            return Err(CAPTURE);
        }
        self.rate = rate;
        self.seen = audio.len();
        // Resume the existing linear resampler on a common source/output
        // boundary, not at the previous callback's fractional sample position.
        let ticks = if rate % 100 == 0 { 100 } else { 1 };
        let block = 16_000 / ticks;
        let start = self.sent / block * (rate as usize / ticks);
        let mut pcm = wavio::to_16k(&audio[start..], rate);
        if rate < 16_000 && !finish {
            // The right neighbour of the last interpolated sample may still
            // arrive. Only the final, closed WAV may repeat its edge sample.
            let stable = (audio.len() - start).saturating_sub(1) * 16_000 / rate as usize;
            pcm.truncate(stable);
        }
        let offset = self.sent % block;
        if pcm.len() < offset { return Err(CAPTURE); }
        pcm.drain(..offset);
        self.sent += pcm.len();
        for sample in &mut pcm { *sample = sample.clamp(-1.0, 1.0); }
        Ok(pcm)
    }
}

fn render(parts: &Parts, names: &[String], finish: bool) -> Value {
    if finish {
        return json!({"text":spell(&parts.committed, names), "final":true});
    }
    // Match whole names across fragment boundaries; spelling preserves the
    // number of characters, not necessarily the number of UTF-8 bytes.
    let text = spell(&format!("{}{}{}", parts.committed, parts.open, parts.tail), names);
    let split = |s: &str, n| s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    let (committed, rest) = text.split_at(split(&text, parts.committed.chars().count()));
    let (open, tail) = rest.split_at(split(rest, parts.open.chars().count()));
    json!({"text":text, "final":false, "committed":committed, "open":open, "tail":tail})
}

#[cfg(test)]
pub(super) fn fixture(names: Vec<String>) -> Result<Stream, Failure> {
    Stream::spawn(move |worker| {
        worker.serve(names, |pcm, finish| {
            if finish {
                assert_eq!(pcm.len(), 1600);
                assert!(pcm.iter().all(|&x| (x + 0.5).abs() < 0.001));
                return Ok(vec![json!({"type":"commit","words":[
                    {"text":"анна","start":0.4,"end":0.6},{"text":"мария!","start":0.6,"end":1.1}
                ]})]);
            }
            if pcm.is_empty() { return Ok(Vec::new()); }
            assert_eq!(pcm, vec![0.5; 16000]);
            Ok(vec![
                json!({"type":"commit","words":[{"text":"Это","start":0.0,"end":0.4}]}),
                json!({"type":"partial","open":[{"text":"анна","start":0.4,"end":0.6}],
                    "tail":[{"text":"мария","start":0.6,"end":1.0}]}),
            ])
        });
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successive_snapshots_match_one_contiguous_resample_including_the_edge() {
        let signal: Vec<f32> = (0..50_013).map(|i| (i % 61) as f32 / 61.0).collect();
        for rate in [8_000, 16_000, 22_050, 44_100, 48_000] {
            let mut cursor = Cursor::default();
            let mut fed = Vec::new();
            for n in [0, 1, 997, 997, 2001, 33_451, 49_999, signal.len()] {
                fed.extend(cursor.advance(&signal[..n], rate, false).unwrap());
            }
            fed.extend(cursor.advance(&signal, rate, true).unwrap());
            let expected = wavio::to_16k(&signal, rate);
            assert_eq!(fed.len(), expected.len());
            assert!(fed.iter().zip(expected).all(|(x, y)| (x - y).abs() < 1e-6));
            assert_eq!(cursor.advance(&signal[..10], rate, true), Err(CAPTURE));
            assert_eq!(cursor.advance(&signal, rate + 1, true), Err(CAPTURE));
        }
    }

    #[test]
    fn failed_open_cancel_and_decode_failure_release_the_worker() {
        assert!(matches!(Stream::spawn(|_| Err(MODEL)), Err(MODEL)));
        for cancel in [false, true] {
            let (done, stopped) = mpsc::channel();
            let stream = Stream::spawn(move |worker| {
                worker.serve(Vec::new(), |_, _| Err(MODEL));
                done.send(()).unwrap();
                Ok(())
            }).unwrap();
            if !cancel {
                let draft = stream.submit((vec![0.25], 16_000), false).unwrap();
                assert_eq!(draft.recv().unwrap(), Err(MODEL));
            }
            drop(stream);
            stopped.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        }
    }

    #[test]
    fn dropping_a_session_interrupts_an_inflight_draft() {
        use std::time::Duration;
        let (entered, started) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let stream = Stream::spawn(move |worker| {
            let cancelled = worker.cancelled.clone();
            worker.serve(Vec::new(), |_, _| {
                assert!(!cancelled.load(Ordering::Acquire));
                entered.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(3)).unwrap();
                if cancelled.load(Ordering::Acquire) { return Err(MODEL); }
                Ok(Vec::new())
            });
            Ok(())
        }).unwrap();
        let answer = stream.submit((vec![0.1; 3200], 16000), false).unwrap();
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        drop(stream);
        release.send(()).unwrap();
        assert_eq!(answer.recv_timeout(Duration::from_secs(3)).unwrap(), Err(MODEL));
    }

    #[test]
    fn finish_queued_during_draft_only_receives_the_suffix() {
        let (release, resume) = mpsc::channel();
        let stream = Stream::spawn(move |worker| {
            worker.serve(Vec::new(), |pcm, finish| {
                if finish {
                    assert_eq!(pcm, [0.75]);
                    return Ok(vec![json!({"type":"commit","words":[{"text":"完成","start":0.0,"end":0.08}]})]);
                }
                resume.recv().unwrap();
                Ok(vec![json!({"type":"partial","open":[{"text":"成","start":0.0,"end":0.04}],
                    "tail":[{"text":"功","start":0.04,"end":0.08,"join":true}]})])
            });
            Ok(())
        }).unwrap();
        let mut audio = vec![0.25; 1280];
        let draft = stream.submit((audio.clone(), 16_000), false).unwrap();
        audio.push(0.75);
        let finish = stream.submit((audio, 16_000), true).unwrap();
        release.send(()).unwrap();
        assert_eq!(draft.recv().unwrap().unwrap(), json!({"text":"成功","final":false,"committed":"","open":"成","tail":"功"}));
        assert_eq!(finish.recv().unwrap().unwrap(), json!({"text":"完成","final":true}));
    }
}
