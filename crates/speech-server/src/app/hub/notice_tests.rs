use super::*;
use crate::jobs::{self, JobFn, JobMeta, JobQueue};
use std::sync::mpsc;
use std::time::Duration;
use tokio::sync::{mpsc as channel, oneshot};
use tower::ServiceExt;

const LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
enum Event {
    Busy(bool),
    Ended(String, JobStatus),
}

use Event::{Busy, Ended};

fn observed(panic_on_completion: bool) -> (JobQueue, channel::UnboundedReceiver<Event>) {
    let (events, receiver) = channel::unbounded_channel();
    let transitions = events.clone();
    let queue = JobQueue::start(
        Some(Arc::new(move |job| {
            events.send(Ended(job.job_id.clone(), job.status)).unwrap();
            if panic_on_completion {
                panic!("completion observer failed");
            }
        })),
        move || {
            let transitions = transitions.clone();
            Some(Arc::new(move |running| transitions.send(Busy(running)).unwrap()))
        },
    );
    (queue, receiver)
}

async fn expect(events: &mut channel::UnboundedReceiver<Event>, expected: Event) {
    let actual = tokio::time::timeout(LIMIT, events.recv()).await.unwrap().unwrap();
    assert_eq!(actual, expected);
}

fn gated(cooperate: bool) -> (JobFn, oneshot::Receiver<()>, mpsc::Sender<()>) {
    let (started, running) = oneshot::channel();
    let (release, gate) = mpsc::channel();
    let job: JobFn = Box::new(move |_| {
        started.send(()).unwrap();
        gate.recv_timeout(LIMIT).unwrap();
        if cooperate {
            jobs::check_cancelled()?;
        }
        Ok(json!(1))
    });
    (job, running, release)
}

fn meta() -> JobMeta {
    JobMeta::new(JobKind::Write, None)
}

#[tokio::test]
async fn each_outcome_balances_even_when_completion_panics() {
    for panic_on_completion in [false, true] {
        let (queue, mut events) = observed(panic_on_completion);
        for outcome in ["ok", "error", "panic"] {
            let job: JobFn = Box::new(move |_| match outcome {
                "ok" => Ok(json!(1)),
                "error" => Err("job error".into()),
                _ => panic!("body failed"),
            });
            let (id, result) = queue.enqueue_awaitable(meta(), job).await.unwrap();
            expect(&mut events, Busy(true)).await;
            let status = if outcome == "ok" { JobStatus::Done } else { JobStatus::Error };
            expect(&mut events, Ended(id, status)).await;
            expect(&mut events, Busy(false)).await;
            let actual = result.await.unwrap();
            match outcome {
                "ok" => assert_eq!(actual.unwrap(), json!(1)),
                "error" => assert_eq!(actual.unwrap_err(), "job error"),
                _ => assert!(actual.unwrap_err().contains("body failed")),
            }
            assert!(events.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn one_busy_pair_spans_fifo_even_with_an_intervening_queued_cancellation() {
    let (queue, mut events) = observed(false);
    let (job, started, release) = gated(true);
    let (first, result) = queue.enqueue_awaitable(meta(), job).await.unwrap();
    tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();
    expect(&mut events, Busy(true)).await;
    let skipped = queue.enqueue(meta(), Box::new(|_| panic!("cancelled job ran"))).await.unwrap();
    let (job, started, finish) = gated(true);
    let (last, pending) = queue.enqueue_awaitable(meta(), job).await.unwrap();
    queue.cancel(&skipped).await.unwrap();
    release.send(()).unwrap();
    tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();
    assert_eq!(result.await.unwrap().unwrap(), json!(1));
    expect(&mut events, Ended(first, JobStatus::Done)).await;
    assert!(events.try_recv().is_err());
    finish.send(()).unwrap();
    expect(&mut events, Ended(last, JobStatus::Done)).await;
    expect(&mut events, Busy(false)).await;
    assert_eq!(pending.await.unwrap().unwrap(), json!(1));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn cancelled_tail_never_releases_running_work_and_late_success_survives() {
    for cooperate in [true, false] {
        let (queue, mut events) = observed(false);
        let (job, started, release) = gated(cooperate);
        let (id, result) = queue.enqueue_awaitable(meta(), job).await.unwrap();
        tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();
        expect(&mut events, Busy(true)).await;
        let (tail, cancelled) = queue.enqueue_awaitable(meta(), Box::new(|_| panic!("tail ran"))).await.unwrap();
        queue.cancel(&tail).await.unwrap();
        assert_eq!(cancelled.await.unwrap().unwrap_err(), jobs::CANCELLED);
        queue.cancel(&id).await.unwrap();
        assert!(events.try_recv().is_err());
        release.send(()).unwrap();
        let status = if cooperate { JobStatus::Cancelled } else { JobStatus::Done };
        expect(&mut events, Ended(id, status)).await;
        expect(&mut events, Busy(false)).await;
        let answer = if cooperate { Err(jobs::CANCELLED.to_owned()) } else { Ok(json!(1)) };
        assert_eq!(result.await.unwrap(), answer);
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn removal_and_abandoned_preview_do_not_leak_activity() {
    let (queue, mut events) = observed(false);
    for kind in [JobKind::Write, JobKind::Frame] {
        let (job, started, release) = gated(false);
        let (id, result) = queue.enqueue_awaitable(JobMeta::new(kind, None), job).await.unwrap();
        tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();
        expect(&mut events, Busy(true)).await;
        drop(result);
        if kind == JobKind::Write {
            queue.remove(&id).await;
        }
        release.send(()).unwrap();
        if kind == JobKind::Frame {
            expect(&mut events, Ended(id.clone(), JobStatus::Done)).await;
            assert_eq!(completion_counter(kind, JobStatus::Done), None);
        }
        expect(&mut events, Busy(false)).await;
        assert!(queue.snapshot(&id).await.is_none());
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn disabled_hub_does_not_affect_delivery() {
    let queue = JobQueue::with_completion_observer(job_ended);
    let (_, pending) = queue.enqueue_awaitable(meta(), Box::new(|_| Ok(json!(7)))).await.unwrap();
    assert_eq!(tokio::time::timeout(LIMIT, pending).await.unwrap().unwrap().unwrap(), json!(7));
}

#[tokio::test]
async fn state_survives_absent_listeners_and_only_transitions_are_broadcast() {
    let api = axum::Router::new()
        .route("/v1/hub/state", axum::routing::get(|| async {
            ([(header::CACHE_CONTROL, "no-store")], Json(json!({"items": [], "news": {"enabled": false}})))
        }))
        .route("/v1/hub/privacy", post(|| async { StatusCode::FORBIDDEN }))
        .layer(from_fn(with_activity));
    let (messages, mut received) = channel::unbounded_channel();
    let (listeners, _) = tokio::sync::broadcast::channel(4);
    let publisher = listeners.clone();
    let queue = JobQueue::start(None, move || {
        let publisher = publisher.clone();
        let messages = messages.clone();
        Some(Arc::new(move |running| {
            publish_activity(running, |message| {
                let delivered = publisher.send(message.clone()).is_ok();
                messages.send((message, delivered)).unwrap();
                delivered
            });
        }))
    });
    let (job, started, release) = gated(true);
    queue.enqueue(meta(), job).await.unwrap();
    tokio::time::timeout(LIMIT, started).await.unwrap().unwrap();
    let first = tokio::time::timeout(LIMIT, received.recv()).await.unwrap().unwrap();
    assert_eq!(first, (json!({"changed":"jobs","busy":true}), false));
    let mut changes = listeners.subscribe();
    for busy in [true, false] {
        let req = Request::builder().uri("/v1/hub/state?lang=en").body(Body::empty()).unwrap();
        let response = api.clone().oneshot(req).await.unwrap();
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let data: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(data, json!({"items": [], "news": {"enabled": false}, "busy": busy}));
        if busy {
            release.send(()).unwrap();
            let message = tokio::time::timeout(LIMIT, changes.recv()).await.unwrap().unwrap();
            assert_eq!(message, json!({"changed":"jobs","busy":false}));
        }
    }
    assert!(changes.try_recv().is_err());
    let request = Request::builder().uri("/v1/hub/privacy").method(Method::POST).body(Body::empty()).unwrap();
    assert_eq!(api.oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
}
