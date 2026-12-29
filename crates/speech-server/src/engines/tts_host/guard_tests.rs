#[test]
fn phrase_completion_racing_cancel_discards_the_take_and_releases_the_engine() {
    use std::sync::atomic::{AtomicBool, Ordering};

    for name in ["Higgs Audio v3", "Qwen3-TTS"] {
        let gate = OperationGate::default();
        let guard = Guard { name, timeout: guard_timeout(name, 1.0), grace: TEST_WAIT, ..test_guard(&gate) };
        let stop = Arc::new(AtomicBool::new(false));
        let request = stop.clone();
        let result = guard.run(None, || stop.load(Ordering::Acquire), || {}, || panic!("retired"), move |_| {
            request.store(true, Ordering::Release);
            Ok(7)
        });
        assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
        assert_eq!(guard.run(None, || false, || panic!(), || panic!(), |_| Ok(8)), Ok(8));
    }
}

#[test]
fn phrase_stop_acknowledgement_and_stall_keep_the_original_cause() {
    use std::sync::atomic::{AtomicU64, Ordering};

    for name in ["Higgs Audio v3", "Qwen3-TTS"] {
        for user_stop in [true, false] {
            for acknowledges in [true, false] {
                let gate = OperationGate::default();
                let guard = Guard {
                    name, timeout: guard_timeout(name, 1.0),
                    grace: if acknowledges { TEST_WAIT } else { Duration::ZERO },
                    ..test_guard(&gate)
                };
                let ticks = Arc::new(AtomicU64::new(0));
                let clock = ticks.clone();
                let epoch = Instant::now();
                let mut attempt = Attempt::new(guard.timeout, Some(Warm::Local));
                attempt.now = Arc::new(move || epoch + Duration::from_secs(clock.load(Ordering::Acquire)));
                attempt.begin();
                let (release, wait) = mpsc::channel();
                let polls = std::cell::Cell::new(0);
                let retired = std::cell::Cell::new(false);
                let worker_ticks = ticks.clone();
                let deadline = guard.timeout.as_secs();
                let phrase = Arc::new(crate::speech::stream::Phrase::begin(name, "late phrase"));
                let error = guard.run_attempt(Arc::new(attempt), Some(phrase.clone()),
                    || user_stop && ticks.load(Ordering::Acquire) != 0,
                    || {
                        polls.set(polls.get() + 1);
                        if acknowledges && polls.get() == 2 {
                            release.send(()).unwrap();
                        }
                    },
                    || retired.set(true),
                    move |sink| {
                        worker_ticks.store(if user_stop { 1 } else { deadline }, Ordering::Release);
                        wait.recv_timeout(TEST_WAIT).unwrap();
                        sink.unwrap().chunk(&[0.3; 480], 24_000);
                        Ok(7)
                    },
                ).unwrap_err();
                assert_eq!(retired.get(), !acknowledges);
                if acknowledges {
                    if user_stop {
                        assert_eq!(error, crate::jobs::CANCELLED);
                    } else {
                        let timeout = t!("render-synth-timeout", engine = name, seconds = deadline);
                        assert_eq!(error, format!("{timeout} (synth phrase #7)"));
                    }
                } else {
                    let blocked = Guard { operation: Operation::Synth, ..guard }
                        .run::<()>(None, || false, || panic!(), || panic!(), |_| panic!("alias entered"));
                    release.send(()).unwrap();
                    let cause = if user_stop { "cancel" } else { "timeout" };
                    assert!(error.starts_with(ENGINE_STUCK) && error.contains(cause), "{error}");
                    for message in [error, blocked.unwrap_err()] {
                        assert!(message.contains(name) && message.contains("synth phrase #7"), "{message}");
                    }
                }
                let until = Instant::now() + TEST_WAIT;
                while gate.available().is_err() {
                    assert!(Instant::now() < until);
                    std::thread::yield_now();
                }
                assert_eq!(phrase.first_ms(), None);
                assert_eq!(guard.run(None, || false, || panic!(), || panic!(), |_| Ok(8)), Ok(8));
            }
        }
    }
}
