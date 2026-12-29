#[test]
fn render_does_not_replay_a_dropped_stream_after_delivery() {
    use super::{AcppError, Arc, Flow, HiggsRender, Model, higgs_phrase};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    touch(&root.join("higgs-custom-test/custom-test.gguf"));
    std::fs::write(root.join("active.json"), r#"{"tts_backend":"cpu","tts":"custom-test"}"#).unwrap();
    let model = Model::selected_higgs(root).unwrap();
    let server = Arc::new(());
    let render = HiggsRender::default();
    let cancel = AtomicBool::new(false);
    let key = "higgs-stream-delivery";
    for aloud in [false, true] {
        for pieces in [1, 2] {
            let mut delivered = Vec::new();
            let rewinds = std::cell::Cell::new(0);
            let result = higgs_phrase(one_at_a_time(key), &cancel, &mut |chunk| delivered.push(chunk.to_vec()),
                aloud, &|| rewinds.set(rewinds.get() + 1), |held, first, receive| {
                    assert!(first, "replayed a partial stream");
                    render.stream(&model, &server, held, |emit| {
                        assert_eq!(emit(&[0.25, 0.5]), Flow::Continue);
                        if pieces == 2 {
                            assert_eq!(emit(&[-0.5]), Flow::Continue);
                        }
                        Err(AcppError::Protocol("missing [DONE]".into()))
                    }, receive, |_, _| panic!())
                });
            assert!(result.unwrap_err().contains("missing [DONE]"));
            assert_eq!(delivered, [vec![0.25, 0.5], vec![-0.5]][..pieces]);
            assert_eq!(rewinds.get(), if aloud { 0 } else { 1 });
            let held = try_one_at_a_time(key).expect("stream retained the slot");
            let mut clean = Vec::new();
            let result = higgs_phrase(held, &cancel, &mut |chunk| clean.extend_from_slice(chunk),
                aloud, &|| panic!(), |held, first, receive| {
                    assert!(first);
                    render.stream(&model, &server, held, |emit| {
                        emit(&[0.75]);
                        Ok(1)
                    }, receive, |_, _| panic!())
                });
            assert_eq!(result.unwrap(), [0.75]);
            assert_eq!(clean, [0.75]);
        }
    }
}

#[test]
fn higgs_retries_only_before_audio_and_rejects_short_success() {
    use super::{AcppError, Flow, higgs_phrase};
    let key = "higgs-stream-before";
    let cancel = AtomicBool::new(false);
    for aloud in [false, true] {
        let mut calls = 0;
        let mut pieces = Vec::new();
        let result = higgs_phrase(one_at_a_time(key), &cancel, &mut |chunk| pieces.push(chunk.to_vec()),
            aloud, &|| panic!(), |_, first, emit| {
                calls += 1;
                if first {
                    assert_eq!(emit(&[]), Flow::Continue);
                    return Ok(Err(AcppError::Protocol("body error".into())));
                }
                emit(&[0.5]);
                Ok(Ok(1))
            });
        assert_eq!(result.unwrap(), [0.5]);
        assert_eq!(calls, 2);
        assert_eq!(pieces, [vec![0.5]]);
        let short = higgs_phrase(one_at_a_time(key), &cancel, &mut |_| {}, aloud, &|| {}, |_, first, emit| {
            assert!(first);
            emit(&[0.5]);
            Ok(Ok(2))
        });
        assert!(short.is_err());
    }
}

#[test]
fn higgs_cancel_releases_waiting_unload_and_asr_without_forwarding_more_audio() {
    use super::{Arc, Flow, UnloadPool, higgs_phrase, one_at_a_time_or_cancel};
    let key = "higgs-stream-cancel";
    let cancel = AtomicBool::new(false);
    let held = one_at_a_time_or_cancel(key, &cancel).unwrap();
    let pool = Arc::new(UnloadPool::default());
    let (ready, waiting) = channel();
    let (done, finished) = channel();
    let unload_ready = ready.clone();
    let unloaded = done.clone();
    let unload = pool.start(move || {
        unload_ready.send(()).unwrap();
        let _held = one_at_a_time(key);
        unloaded.send(()).unwrap();
    }, |work| std::thread::Builder::new().spawn(work)).unwrap();
    let asr = std::thread::spawn(move || {
        ready.send(()).unwrap();
        let _held = one_at_a_time_or_cancel(key, &AtomicBool::new(false)).unwrap();
        done.send(()).unwrap();
    });
    let wait = Duration::from_secs(5);
    let mut delivered = Vec::new();
    let result = higgs_phrase(held, &cancel, &mut |chunk| delivered.extend_from_slice(chunk),
        true, &|| panic!(), |_, first, emit| {
            assert!(first);
            emit(&[0.25]);
            waiting.recv_timeout(wait).unwrap();
            waiting.recv_timeout(wait).unwrap();
            assert_eq!(finished.recv_timeout(Duration::from_millis(50)), Err(RecvTimeoutError::Timeout));
            cancel.store(true, Ordering::SeqCst);
            assert_eq!(emit(&[0.5]), Flow::Stop);
            Ok(Ok(1))
        });
    assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
    assert_eq!(delivered, [0.25]);
    finished.recv_timeout(wait).unwrap();
    finished.recv_timeout(wait).unwrap();
    unload.join().unwrap();
    asr.join().unwrap();
    assert!(pool.is_idle());
    assert!(try_one_at_a_time(key).is_some());
}
