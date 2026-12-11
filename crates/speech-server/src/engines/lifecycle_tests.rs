//! Whole-engine-lifecycle scenarios: the audio.cpp gate (one per backend), a cancelled request, a deferred unload and
//! the load barrier, a poisoned gate, and a phrase dropped in the middle of its stream. Every test drives the real
//! lifecycle helpers with scripted threads and channels — no engine, no server, no sleeps to make things happen: the
//! only waits are bounded receives, and they pass as soon as the event they wait for arrives.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use super::acpp::{self, PendingUnloads, UnloadClass};

const WAIT: Duration = Duration::from_secs(10);

/// What nothing was told: a job that is not cancelled.
fn running() -> bool {
    false
}

/// A phrase's consumer as the studio's window is: the sound queued for it, where the take before the current attempt
/// ended (its mark), and the rewinds it was told about.
struct Consumer {
    queued: RefCell<Vec<f32>>,
    mark: Cell<usize>,
    rewinds: Cell<usize>,
}

impl Consumer {
    fn new() -> Self {
        Consumer { queued: RefCell::new(Vec::new()), mark: Cell::new(0), rewinds: Cell::new(0) }
    }

    fn deliver(&self, samples: &[f32]) {
        self.queued.borrow_mut().extend_from_slice(samples);
    }

    fn set_mark(&self) {
        self.mark.set(self.queued.borrow().len());
    }

    fn rewind(&self) {
        self.rewinds.set(self.rewinds.get() + 1);
        let mark = self.mark.get();
        self.queued.borrow_mut().truncate(mark);
    }

    fn heard(&self) -> Vec<f32> {
        self.queued.borrow().clone()
    }
}

#[test]
fn the_gates_of_the_stages_are_their_own() {
    let card = acpp::backend_key(acpp_server::Backend::Cuda);
    let processor = acpp::backend_key(acpp_server::Backend::Cpu);
    assert_ne!(card, processor, "the card and the processor have a gate each");
    let held = acpp::one_at_a_time(card);
    let (got, heard) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _processor = acpp::one_at_a_time(processor);
        let _ = got.send(());
    });
    heard.recv_timeout(WAIT).expect("the processor's request waited for the card's");
    worker.join().expect("the processor's request ended");
    drop(held);
}

#[test]
fn one_backend_gate_keeps_its_requests_apart() {
    let key = acpp::backend_key(acpp_server::Backend::Cuda);
    let held = acpp::one_at_a_time(key);
    let (started, entered) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _ = started.send(());
        let _gate = acpp::one_at_a_time(key);
        let _ = done.send(());
    });
    entered.recv_timeout(WAIT).expect("the second request started");
    assert!(finished.recv_timeout(Duration::from_millis(250)).is_err(), "a second request went into the server while the first held its gate");
    drop(held);
    finished.recv_timeout(WAIT).expect("the second request never got the gate");
    worker.join().expect("the second request ended");
}

#[test]
fn a_cancelled_request_stops_waiting_for_the_gate() {
    let key = acpp::backend_key(acpp_server::Backend::Vulkan);
    let held = acpp::one_at_a_time(key);
    let cancel = Arc::new(AtomicBool::new(false));
    let (started, entered) = mpsc::channel();
    let waiter = {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            let _ = started.send(());
            acpp::one_at_a_time_or_cancel(key, &cancel).map(|_gate| ())
        })
    };
    entered.recv_timeout(WAIT).expect("the request started");
    cancel.store(true, Ordering::SeqCst);
    let answer = waiter.join().expect("the cancelled request ended");
    assert_eq!(answer.err().as_deref(), Some(crate::jobs::CANCELLED), "a request cancelled while it waited for the gate returns");
    drop(held);
    assert!(acpp::one_at_a_time_or_cancel(key, &AtomicBool::new(false)).is_ok(), "the gate is free after the holder lets go");
}

#[test]
fn a_cancel_already_asked_for_is_not_thrown_away_when_the_gate_opens() {
    let key = acpp::backend_key(acpp_server::Backend::Metal);
    let held = acpp::one_at_a_time(key);
    let cancelled = AtomicBool::new(true);
    assert_eq!(acpp::one_at_a_time_or_cancel(key, &cancelled).unwrap_err(), crate::jobs::CANCELLED, "a cancel is kept while the gate is held");
    drop(held);
    assert_eq!(acpp::one_at_a_time_or_cancel(key, &cancelled).unwrap_err(), crate::jobs::CANCELLED, "and after it opens the phrase does not start");
}

#[test]
fn a_panicked_request_does_not_poison_the_gate() {
    let key = acpp::backend_key(acpp_server::Backend::Cpu);
    let boom = std::panic::catch_unwind(|| {
        let _gate = acpp::one_at_a_time(key);
        panic!("a request panicked while it held the gate");
    });
    assert!(boom.is_err(), "the request panicked");
    let _gate = acpp::one_at_a_time(key);
    drop(_gate);
    let free = AtomicBool::new(false);
    let _gate = acpp::one_at_a_time_or_cancel(key, &free).expect("a poisoned gate is free and waiting on it works");
}

#[test]
fn a_deferred_unload_frees_the_memory_of_its_own_stage() {
    use acpp_server::Backend;
    assert_eq!(acpp::unload_class(Backend::Cpu), UnloadClass::Cpu);
    assert_eq!(acpp::unload_class(Backend::Cuda), UnloadClass::Gpu);
    assert_eq!(acpp::unload_class(Backend::Vulkan), UnloadClass::Gpu);
    assert_eq!(acpp::unload_class(Backend::Metal), UnloadClass::Gpu);
}

#[test]
fn a_load_waits_for_the_model_let_go_before_it() {
    let pending = Arc::new(PendingUnloads::default());
    let (release, released) = mpsc::channel::<()>();
    pending.enqueue(UnloadClass::Gpu, std::thread::spawn(move || {
        let _ = released.recv();
    }));
    let (done, finished) = mpsc::channel();
    let waiter = {
        let pending = pending.clone();
        std::thread::spawn(move || {
            let answer = pending.wait(UnloadClass::Gpu, &running);
            let _ = done.send(());
            answer
        })
    };
    assert!(finished.recv_timeout(Duration::from_millis(250)).is_err(), "the load went on while the unload was still in flight");
    release.send(()).expect("the unload is released");
    finished.recv_timeout(WAIT).expect("the load went on after the unload ended");
    waiter.join().expect("the loader did not panic").expect("the barrier let the load go");
}

#[test]
fn a_second_loader_waits_for_the_unload_the_first_one_is_joining() {
    let pending = Arc::new(PendingUnloads::default());
    let (release, released) = mpsc::channel::<()>();
    pending.enqueue(UnloadClass::Gpu, std::thread::spawn(move || {
        let _ = released.recv();
    }));
    let (done1, finished1) = mpsc::channel();
    let (done2, finished2) = mpsc::channel();
    let first = {
        let pending = pending.clone();
        std::thread::spawn(move || {
            let answer = pending.wait(UnloadClass::Gpu, &running);
            let _ = done1.send(());
            answer
        })
    };
    let second = {
        let pending = pending.clone();
        std::thread::spawn(move || {
            let answer = pending.wait(UnloadClass::Gpu, &running);
            let _ = done2.send(());
            answer
        })
    };
    assert!(finished1.recv_timeout(Duration::from_millis(250)).is_err(), "a loader went on while the unload was in flight");
    assert!(finished2.recv_timeout(Duration::from_millis(250)).is_err(), "the second loader saw an empty queue and went on");
    release.send(()).expect("the unload is released");
    finished1.recv_timeout(WAIT).expect("the first loader never returned");
    finished2.recv_timeout(WAIT).expect("the second loader never returned");
    first.join().expect("the first loader did not panic").expect("the first barrier let the load go");
    second.join().expect("the second loader did not panic").expect("the second barrier let the load go");
}

#[test]
fn an_unload_enqueued_while_a_barrier_waits_is_not_lost() {
    let pending = Arc::new(PendingUnloads::default());
    let (release, released) = mpsc::channel::<()>();
    pending.enqueue(UnloadClass::Gpu, std::thread::spawn(move || {
        let _ = released.recv();
    }));
    let waiter = {
        let pending = pending.clone();
        std::thread::spawn(move || pending.wait(UnloadClass::Gpu, &running))
    };
    let unloaded = Arc::new(AtomicBool::new(false));
    {
        let unloaded = unloaded.clone();
        pending.enqueue(UnloadClass::Gpu, std::thread::spawn(move || unloaded.store(true, Ordering::SeqCst)));
    }
    release.send(()).expect("the first unload is released");
    waiter.join().expect("the loader did not panic").expect("the barrier let the load go");
    // the unload enqueued during the join was not drained by the first barrier: the next load joins it
    pending.wait(UnloadClass::Gpu, &running).expect("the second barrier did not panic");
    assert!(unloaded.load(Ordering::SeqCst), "the unload enqueued during the join was lost");
}

#[test]
fn a_cancelled_loader_stops_waiting_and_keeps_the_unload_tracked() {
    let pending = Arc::new(PendingUnloads::default());
    let (release, released) = mpsc::channel::<()>();
    let unloaded = Arc::new(AtomicBool::new(false));
    {
        let unloaded = unloaded.clone();
        pending.enqueue(UnloadClass::Gpu, std::thread::spawn(move || {
            let _ = released.recv();
            unloaded.store(true, Ordering::SeqCst);
        }));
    }
    let cancel = Arc::new(AtomicBool::new(true));
    let waiter = {
        let pending = pending.clone();
        let cancel = cancel.clone();
        std::thread::spawn(move || pending.wait(UnloadClass::Gpu, &|| cancel.load(Ordering::SeqCst)))
    };
    let answer = waiter.join().expect("the loader did not panic");
    assert_eq!(answer.err().as_deref(), Some(crate::jobs::CANCELLED), "a cancelled job stops waiting for the unload");
    assert!(!unloaded.load(Ordering::SeqCst), "the unload is still running, not abandoned with the barrier");
    release.send(()).expect("the unload is released");
    pending.wait(UnloadClass::Gpu, &running).expect("the next load joins the unload the cancelled one left");
    assert!(unloaded.load(Ordering::SeqCst), "the unload the cancelled barrier left was not joined");
}

#[test]
fn an_unload_that_could_not_start_is_reported_to_the_next_load_of_its_memory() {
    let pending = PendingUnloads::default();
    pending.failed(UnloadClass::Cpu, "the processor's model stays in memory".into());
    assert!(pending.wait(UnloadClass::Gpu, &running).is_ok(), "the card's load is not told of the processor's failure");
    assert_eq!(pending.wait(UnloadClass::Cpu, &running).unwrap_err(), "the processor's model stays in memory");
    assert!(pending.wait(UnloadClass::Cpu, &running).is_ok(), "the failure is told once");
}

#[test]
fn the_processor_s_unload_does_not_hold_up_the_card() {
    let pending = Arc::new(PendingUnloads::default());
    let (release, released) = mpsc::channel::<()>();
    let finished = Arc::new(AtomicBool::new(false));
    {
        let finished = finished.clone();
        pending.enqueue(UnloadClass::Cpu, std::thread::spawn(move || {
            let _ = released.recv();
            finished.store(true, Ordering::SeqCst);
        }));
    }
    // a card load must not wait for the processor's unload, as the stages are independent
    pending.wait(UnloadClass::Gpu, &running).expect("the card's barrier returned");
    assert!(!finished.load(Ordering::SeqCst), "the processor's unload is still in flight");
    release.send(()).expect("the processor's unload is released");
    pending.wait(UnloadClass::Cpu, &running).expect("the processor's barrier returned");
    assert!(finished.load(Ordering::SeqCst), "the processor's unload was joined by its own barrier");
}

#[test]
fn a_card_unload_holds_up_a_card_load() {
    let pending = Arc::new(PendingUnloads::default());
    let (release, released) = mpsc::channel::<()>();
    let finished = Arc::new(AtomicBool::new(false));
    {
        let finished = finished.clone();
        pending.enqueue(UnloadClass::Gpu, std::thread::spawn(move || {
            let _ = released.recv();
            finished.store(true, Ordering::SeqCst);
        }));
    }
    let (done, loaded) = mpsc::channel();
    let loader = {
        let pending = pending.clone();
        std::thread::spawn(move || {
            let answer = pending.wait(UnloadClass::Gpu, &running);
            let _ = done.send(());
            answer
        })
    };
    assert!(loaded.recv_timeout(Duration::from_millis(250)).is_err(), "the card's load went on before the old weights were freed");
    release.send(()).expect("the unload is released");
    loaded.recv_timeout(WAIT).expect("the card's load never went on");
    loader.join().expect("the loader did not panic").expect("the card's barrier let the load go");
    assert!(finished.load(Ordering::SeqCst), "the card's load went on before the old weights were freed");
}

#[test]
fn a_dropped_subphrase_is_said_again_without_duplicating_or_cutting_the_block() {
    let consumer = Consumer::new();
    consumer.deliver(&[5.0; 30]); // the block's earlier subphrase is already queued and keeps playing
    consumer.set_mark();
    let attempts = Cell::new(0usize);
    let saved = acpp::stream_phrase(
        |deliver| {
            attempts.set(attempts.get() + 1);
            let mut say = |d: &[f32]| {
                consumer.deliver(d);
                deliver(d);
            };
            if attempts.get() == 1 {
                say(&[7.0; 20]);
                say(&[8.0; 10]);
                Err("the stream dropped".to_string())
            } else {
                say(&[9.0; 25]);
                Ok(())
            }
        },
        || Ok(()),
        || Ok(()),
        false,
        &|| consumer.rewind(),
    )
    .expect("the second attempt gives the phrase");
    assert_eq!(attempts.get(), 2);
    assert_eq!(consumer.rewinds.get(), 1, "the dropped attempt is taken back before the replay");
    assert_eq!(saved.len(), 25, "the saved take is the attempt that came whole");
    let heard = consumer.heard();
    assert_eq!(heard.len(), 55, "the earlier subphrase (30) and the replay (25): the dropped 20+10 is not heard twice");
    assert!(heard[..30].iter().all(|s| *s == 5.0), "the block's earlier subphrase is not cut");
    assert!(heard[30..].iter().all(|s| *s == 9.0), "the dropped attempt's pieces are taken back");
}

#[test]
fn a_phrase_already_heard_aloud_is_given_up_rather_than_said_twice() {
    let consumer = Consumer::new();
    let attempts = Cell::new(0usize);
    let error = acpp::stream_phrase(
        |deliver| {
            attempts.set(attempts.get() + 1);
            consumer.deliver(&[1.0; 12]);
            deliver(&[1.0; 12]);
            Err("the stream dropped".to_string())
        },
        || Ok(()),
        || Ok(()),
        true,
        &|| consumer.rewind(),
    )
    .expect_err("a phrase a live player already has the prefix of is not said again");
    assert_eq!(attempts.get(), 1, "no retry after the live player heard the prefix");
    assert_eq!(consumer.rewinds.get(), 0, "a live player cannot unhear the prefix");
    assert_eq!(consumer.heard().len(), 12, "what was heard stays");
    assert!(error.contains("dropped"), "{error}");
}

#[test]
fn a_phrase_dropped_before_its_first_piece_is_asked_again_without_a_rewind() {
    let consumer = Consumer::new();
    let attempts = Cell::new(0usize);
    let saved = acpp::stream_phrase(
        |deliver| {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                Err("the stream dropped".to_string())
            } else {
                deliver(&[2.0; 4]);
                Ok(())
            }
        },
        || Ok(()),
        || Ok(()),
        false,
        &|| consumer.rewind(),
    )
    .expect("the phrase is asked again");
    assert_eq!(attempts.get(), 2);
    assert_eq!(saved.len(), 4);
    assert_eq!(consumer.rewinds.get(), 0, "nothing of the phrase reached the consumer: no rewind is needed");
}

#[test]
fn a_phrase_that_keeps_dropping_is_given_up_after_three_attempts() {
    let consumer = Consumer::new();
    let attempts = Cell::new(0usize);
    let error = acpp::stream_phrase(
        |deliver| {
            attempts.set(attempts.get() + 1);
            deliver(&[3.0; 5]);
            Err(format!("drop {}", attempts.get()))
        },
        || Ok(()),
        || Ok(()),
        false,
        &|| consumer.rewind(),
    )
    .expect_err("three attempts are enough");
    assert_eq!(attempts.get(), 3);
    assert_eq!(consumer.rewinds.get(), 3, "each dropped attempt is taken back");
    assert!(consumer.heard().is_empty(), "the last dropped attempt is not left queued");
    assert_eq!(error, "drop 3");
}

#[test]
fn a_server_that_ended_mid_phrase_is_started_again_for_another_try() {
    let attempts = Cell::new(0usize);
    let restarts = Cell::new(0usize);
    let saved = acpp::stream_phrase(
        |deliver| {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                Err("the connection was dropped".to_string())
            } else {
                deliver(&[4.0; 6]);
                Ok(())
            }
        },
        || {
            restarts.set(restarts.get() + 1);
            Ok(())
        },
        || if attempts.get() == 1 { Err("the server ended".to_string()) } else { Ok(()) },
        false,
        &|| {},
    )
    .expect("the phrase is asked again on the server started again");
    assert_eq!(attempts.get(), 2);
    assert_eq!(restarts.get(), 1, "the server is started exactly once for the retry");
    assert_eq!(saved.len(), 6);
}

#[test]
fn a_server_that_ended_gives_its_own_error_when_the_attempts_run_out() {
    let restarts = Cell::new(0usize);
    let error = acpp::stream_phrase(
        |_| Err("a dropped phrase".to_string()),
        || {
            restarts.set(restarts.get() + 1);
            Ok(())
        },
        || Err("the server ended".to_string()),
        false,
        &|| {},
    )
    .expect_err("a server that is gone fails the phrase");
    assert_eq!(error, "the server ended", "the cause is the server, not the last stream error");
    assert_eq!(restarts.get(), 2);
}

#[test]
fn a_server_that_cannot_be_started_again_reports_why() {
    let error = acpp::stream_phrase(
        |_| Err("a dropped phrase".to_string()),
        || Err("the engine program is gone".to_string()),
        || Err("the server ended".to_string()),
        false,
        &|| {},
    )
    .expect_err("no phrase without a server");
    assert_eq!(error, "the engine program is gone");
}

#[test]
fn a_stopped_live_phrase_does_not_wait_for_the_recogniser_gate() {
    let key = "lifecycle-asr-gate";
    let held = acpp::one_at_a_time(key);
    let stopped = AtomicBool::new(true);
    assert!(super::asr::live_gate(key, Some(&stopped)).is_none(), "a stopped conversation leaves the phrase instead of waiting");
    drop(held);
    let free = AtomicBool::new(false);
    assert!(super::asr::live_gate(key, Some(&free)).is_some(), "a running conversation takes the gate");
    assert!(super::asr::live_gate(key, None).is_some(), "a take check has no conversation to stop it");
}

#[test]
fn a_stop_wakes_a_live_phrase_that_waits_for_the_recogniser_gate() {
    let key = "lifecycle-asr-stop";
    let held = acpp::one_at_a_time(key);
    let stop = Arc::new(AtomicBool::new(false));
    let (started, entered) = mpsc::channel();
    let waiter = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let _ = started.send(());
            super::asr::live_gate(key, Some(stop.as_ref())).is_none()
        })
    };
    entered.recv_timeout(WAIT).expect("the phrase started waiting");
    stop.store(true, Ordering::SeqCst);
    assert!(waiter.join().expect("the phrase ended"), "Stop recording returned instead of waiting for the other stage");
    drop(held);
}

#[test]
fn a_cancelled_turn_question_is_not_a_conversation_failure() {
    let running = AtomicBool::new(false);
    let stopping = AtomicBool::new(true);
    assert!(crate::listening::turn_failure(crate::jobs::CANCELLED, &running).is_none(), "a cancelled question is no model failure");
    assert!(crate::listening::turn_failure("the model broke", &stopping).is_none(), "nor anything asked while the session stops");
    assert!(crate::listening::turn_failure("the model broke", &running).is_some(), "a real failure is kept for the conversation");
}
