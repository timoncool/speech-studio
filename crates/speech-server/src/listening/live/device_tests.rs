use super::*;
use acpp_server::asset::Build;

fn selection(models: &Path, card: &str) {
    let selection = json!({
        "asr_backend":"gpu", "tts_backend":"gpu", "vad_backend":"cpu", "langid_backend":"cpu",
        "device_selection":{
            "asr_backend":{"backend":"gpu","indexed":true,"target":card},
            "tts_backend":{"backend":"gpu","indexed":true,"target":card}
        }
    });
    std::fs::write(models.join("active.json"), selection.to_string()).unwrap();
}

#[test]
fn both_targets_are_admitted_together_and_busy_or_cancelled_never_launches() {
    let before = std::env::var_os("DUB_ASR_BACKEND");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    std::fs::create_dir(&models).unwrap();
    let plans = || {
        let snapshot = Sessions::pin_live(root, &models).unwrap();
        let key = snapshot.live_devices().unwrap();
        let plans = [acpp::PARAKEET, acpp::SMART_TURN].map(|id|
            ServerPlan::new(root, &models, Build::Cuda13, id, snapshot.clone()).unwrap());
        (key, plans)
    };
    for (first, second) in [("live-a", "live-b"), ("live-b", "live-a")] {
        selection(&models, first);
        let (key, active) = plans();
        selection(&models, second);
        let (next, proposed) = plans();
        assert_ne!(key, next);
        assert_ne!(proposed[0].key(), proposed[1].key(), "waiting for turn cannot block ASR on the same card");
        let occupied = proposed.each_ref().map(|plan| acpp::one_at_a_time(plan.key()));
        for (old, new) in active.iter().zip(proposed) {
            assert_eq!(old.target(), Some(first));
            assert_eq!(new.target(), Some(second));
            assert_eq!(old.key(), acpp::detector_gate(old.id, first).as_deref().unwrap_or(first));
            assert_eq!(new.key(), acpp::detector_gate(new.id, second).as_deref().unwrap_or(second));
            assert_eq!(new.clone().activate_live(&LiveStop::default(), Some(old)).err().as_deref(), Some("busy"));
            let stop = LiveStop::default();
            stop.finish();
            assert_eq!(new.activate_live(&stop, Some(old)).err().as_deref(), Some(crate::jobs::CANCELLED));
        }
        drop(occupied);
        for plan in plans().1 {
            plan.dispatch(|p| {
                let _gate = acpp::try_one_at_a_time(p.key()).ok_or("busy")?;
                assert_eq!(p.target(), Some(second));
                assert_eq!(p.key(), acpp::detector_gate(p.id, second).as_deref().unwrap_or(second));
                Ok(())
            }).unwrap();
        }
    }
    assert_eq!(before, std::env::var_os("DUB_ASR_BACKEND"));
}

struct Frames(usize);

impl slots::Session<slots::Live> for Frames {
    fn process(&mut self, frame: LiveFrame, _: slots::Cancel<'_>) -> slots::Check<LiveResult> {
        match frame {
            LiveFrame::Recognize { pcm16k, .. } => {
                self.0 += pcm16k.len();
                Ok(LiveResult::Text(self.0.to_string(), vec![]))
            }
            LiveFrame::Flush => Ok(LiveResult::Text(std::mem::take(&mut self.0).to_string(), vec![])),
            LiveFrame::Reset => Ok(LiveResult::Done),
            _ => Err("invalid_frame"),
        }
    }
}

fn wait_for(predicate: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn pcm_finishes_once_before_handover_and_stop_interrupts_pending_change() {
    let _slot = TEST_SLOT.lock().unwrap();
    for cancel in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let models = root.join("models");
        std::fs::create_dir(&models).unwrap();
        let save = |backend: &str| {
            std::fs::write(models.join("active.json"), json!({
                "asr_backend":"cpu","vad_backend":"cpu","langid_backend":"cpu","tts_backend":backend
            }).to_string()).unwrap();
        };
        save("cpu");
        let mut binding = Binding {
            recognizer: Some(Arc::new(StageSession { cancelled: Arc::new(AtomicBool::new(false)),
                session: Mutex::new(Box::new(Frames(0))) })),
            turn: Some(Turn::Timer), label: "fixture".into(), ..Default::default()
        };
        binding.activate(root, &models, "ru", &LiveStop::default()).unwrap();
        let devices = binding.devices.clone().unwrap();
        let (send, from) = channel();
        let repo = root.to_owned();
        let library = models.clone();
        start_with(root, &models, "ru", || Ok((binding, move |stop: Arc<LiveStop>| {
            Ok(std::thread::spawn(move || {
                let mut audio = Audio::new(from, std::time::Instant::now());
                listen(&devices, &repo, &library, "ru", &mut audio, &stop, &|| 16_000, |plan, _, _| {
                    assert_eq!(plan.key[0][3][0], "cpu");
                    Ok(vec![(0.0, 1.0)])
                }).unwrap();
            }))
        }))).unwrap();
        send.send(vec![0.25; 16_000]).unwrap();
        wait_for(|| state()["partial"]["text"] == "16000");
        let generation = active_profile()["generation"].as_u64().unwrap();
        save("auto");
        std::thread::scope(|scope| {
            let change = scope.spawn(|| configure(root, &models, None, Some(generation), None,
                serde_json::from_value(json!({"input":"half_duplex", "turn":"timer"})).unwrap(), &[]));
            wait_for(|| active_profile()["pending"] == true);
            assert_eq!(active_profile()["generation"], generation);
            assert!(state()["lines"].as_array().unwrap().is_empty());
            if cancel {
                let lines = finish().unwrap();
                assert_eq!(lines.len(), 1);
                assert!(change.join().unwrap().is_err());
            } else {
                send.send(vec![0.0; 16_000]).unwrap();
                change.join().unwrap().unwrap();
                assert_ne!(active_profile()["generation"], generation);
                assert_eq!(active_profile()["input"], "half_duplex");
                assert_eq!(with(|l| l.worker.as_ref().unwrap().binding.devices.as_ref().unwrap().key[0][3][0].clone()).unwrap(), "auto");
                let lines = finish().unwrap();
                assert_eq!(lines.len(), 1);
                assert_eq!(lines[0].2, "18400");
            }
        });
        assert!(finish().unwrap().is_empty());
    }
}

#[test]
fn failed_ready_worker_keeps_the_tap_and_generation_for_retry() {
    let _slot = TEST_SLOT.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("active.json"), r#"{"asr_backend":"cpu","vad_backend":"cpu"}"#).unwrap();
    start_with(root, &models, "ru", || Ok(("A".into(), |stop: Arc<LiveStop>| {
        Ok(std::thread::spawn(move || {
            while !stop.stopped.load(Ordering::Acquire) { std::thread::sleep(Duration::from_millis(2)); }
        }))
    }))).unwrap();
    let (old, generation, audio) = with(|l| {
        let worker = l.worker.as_ref().unwrap();
        (l.stop.clone(), worker.generation, worker.audio.clone())
    }).unwrap();
    audio.lock().unwrap().pending.extend([0.1, 0.2]);
    let mut next = Binding { label: "B".into(), turn: Some(Turn::Timer), ..Default::default() };
    next.activate(root, &models, "ru", &old).unwrap();
    {
        let _change = Change::reserve(&old, generation).unwrap();
        let failure = switch_with(root, &models, |_| Ok((next.clone(), |_| Err("not_ready".into()))));
        assert_eq!(failure.unwrap_err(), "not_ready");
    }
    assert!(!old.stopped.load(Ordering::Acquire));
    assert_eq!(active_profile()["generation"], generation);
    assert_eq!(engine().unwrap().0, "A");
    let _change = Change::reserve(&old, generation).unwrap();
    switch_with(root, &models, |_| Ok((next, |_| Ok(std::thread::spawn(|| {}))))).unwrap();
    assert_eq!(engine().unwrap().0, "B");
    let current = with(|l| l.worker.as_ref().unwrap().audio.clone()).unwrap();
    assert!(Arc::ptr_eq(&current, &audio));
    assert_eq!(current.lock().unwrap().pending, [0.1, 0.2]);
    assert!(finish().unwrap().is_empty());
}

#[test]
fn shared_card_releases_on_last_close_and_late_events_cannot_reach_restart() {
    let _slot = TEST_SLOT.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    let start_card = |card| {
        let lease = PhysicalLease::fixture(card, false).unwrap();
        move |stop: Arc<LiveStop>| Ok(std::thread::spawn(move || {
            let _lease = lease;
            while !stop.stopped.load(Ordering::Acquire) { std::thread::sleep(Duration::from_millis(2)); }
        }))
    };
    start_with(root, &models, "ru", || Ok(("A".into(), start_card(211)))).unwrap();
    let old = with(|l| l.stop.clone()).unwrap();
    let shared = PhysicalLease::fixture(211, false).unwrap();
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("active.json"), r#"{"asr_backend":"cpu"}"#).unwrap();
    let cpu = ServerPlan::new(root, &models, Build::Cpu, acpp::PARAKEET,
        Sessions::pin_live(root, &models).unwrap()).unwrap();
    assert_eq!(cpu.key(), "cpu");
    type_line("once").unwrap();
    switch_with(root, &models, |_| Ok(("B".into(), start_card(212)))).unwrap();
    publish_partial(&old, 0.0, "late".into(), vec![], true);
    assert!(state()["draft"].is_null());
    assert!(PhysicalLease::fixture(211, true).is_err());
    drop(shared);
    drop(PhysicalLease::fixture(211, true).unwrap());
    assert!(PhysicalLease::fixture(212, true).is_err());
    let heard = cpu.dispatch(|plan| {
        let _gate = acpp::one_at_a_time(plan.key());
        Ok("independent")
    }).unwrap();
    assert_eq!(heard, "independent");
    assert_eq!(finish().unwrap(), [(0.0, 0.0, "once".into())]);
    drop(PhysicalLease::fixture(212, true).unwrap());
}
