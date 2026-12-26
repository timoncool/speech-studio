use std::future::Future;

pub(super) async fn check<T, E: std::fmt::Display, W: std::fmt::Display, SendCheck, Wait>(
    active: impl Fn() -> bool,
    send: impl FnOnce() -> SendCheck,
    wait_for_language: impl FnOnce() -> Wait,
) -> Option<T>
where
    SendCheck: Future<Output = Option<Result<Option<T>, E>>>,
    Wait: Future<Output = Result<(), W>>,
{
    if !active() {
        return None;
    }
    let update = match send().await? {
        Ok(update) => update?,
        Err(error) => {
            eprintln!("[ERROR] Update check: {error}");
            return None;
        }
    };
    if !active() {
        return None;
    }
    if let Err(error) = wait_for_language().await {
        eprintln!("[ERROR] Waiting for the window language: {error}");
        return None;
    }
    active().then_some(update)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn queued_and_repeated_checks_never_send_without_a_live_grant() {
        assert!(speech_server::automatic_update_permit().is_none());
        tauri::async_runtime::block_on(async {
            let active = Cell::new(true);
            let attempts = Cell::new(0);
            let send = || async {
                attempts.set(attempts.get() + 1);
                Some(Ok::<_, &str>(Some(42)))
            };
            let wait = || async { Ok::<_, &str>(()) };
            let queued = check(|| active.get(), send, wait);
            active.set(false);
            assert_eq!(queued.await, None);
            for _ in 0..3 {
                assert_eq!(check(|| active.get(), send, wait).await, None);
            }
            assert_eq!(attempts.get(), 0);
            active.set(true);
            assert_eq!(check(|| active.get(), send, wait).await, Some(42));
            let delayed = check(|| active.get(), send, || async {
                active.set(false);
                Ok::<_, &str>(())
            }).await;
            assert_eq!(delayed, None);
            assert_eq!(attempts.get(), 2);
        });
    }

    #[test]
    fn revoked_response_and_transport_failure_never_reach_the_prompt() {
        tauri::async_runtime::block_on(async {
            let waits = Cell::new(0);
            let wait = || async {
                waits.set(waits.get() + 1);
                Ok::<_, &str>(())
            };
            for reply in [None, Some(Err("offline")), Some(Ok(None::<u8>))] {
                assert_eq!(check(|| true, || async { reply }, wait).await, None);
            }
            assert_eq!(waits.get(), 0);
        });
    }
}
