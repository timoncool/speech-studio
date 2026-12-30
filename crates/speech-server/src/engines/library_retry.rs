use std::path::Path;
use std::time::Duration;

use libloading::Error;

pub(super) fn transient_asr(error: &dub_asr::AsrError) -> bool {
    let dub_asr::AsrError::Parakeet(message) = error else { return false };
    // HeardLanguage expands a shared detection error via AsrError::Display.
    let message = message.strip_prefix("parakeet: ").unwrap_or(message);
    let reason = match message.rsplit_once(": ") {
        Some((path, reason)) => {
            if path.contains(": ") || path.contains(['\r', '\n'])
                || path.rsplit(['/', '\\']).next() != Some("transcribe.dll") {
                return false;
            }
            reason
        }
        None => message,
    };
    reason == "LoadLibraryExW failed" || reason == Error::LoadLibraryExWUnknown.to_string()
}

pub(super) fn retry<T>(
    mut run: impl FnMut() -> T,
    transient: impl Fn(&T) -> bool,
    cancelled: impl Fn() -> bool,
    mut wait: impl FnMut(Duration),
) -> Result<T, String> {
    let mut result = run();
    for millis in [250, 500] {
        if !transient(&result) {
            break;
        }
        if cancelled() {
            return Err(crate::jobs::CANCELLED.into());
        }
        tracing::warn!("LoadLibraryExW failed without a system error; retrying in {millis} ms");
        wait(Duration::from_millis(millis));
        if cancelled() {
            return Err(crate::jobs::CANCELLED.into());
        }
        result = run();
    }
    Ok(result)
}

pub(super) fn native<T>(
    path: &Path, load: impl FnMut() -> Result<T, Error>, wait: impl FnMut(Duration),
) -> Result<T, String> {
    retry(load, |result| matches!(result, Err(Error::LoadLibraryExWUnknown)), crate::jobs::cancelled, wait)?
        .map_err(|error| {
            let mut message = format!("{}: {error}", path.display());
            let mut source = std::error::Error::source(&error);
            while let Some(cause) = source {
                #[cfg(windows)]
                message.push_str(&format!(" (os error {cause:?})"));
                #[cfg(not(windows))]
                message.push_str(&format!(": {cause}"));
                source = cause.source();
            }
            message
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_load_failure_exhausts_two_delays() {
        let mut calls = 0;
        let mut delays = Vec::new();
        let result = native(Path::new("qwen.dll"), || {
            calls += 1;
            Err::<(), _>(Error::LoadLibraryExWUnknown)
        }, |delay| delays.push(delay.as_millis()));
        assert_eq!(result.unwrap_err(), format!("qwen.dll: {}", Error::LoadLibraryExWUnknown));
        assert_eq!(calls, 3);
        assert_eq!(delays, [250, 500]);
    }

    #[test]
    fn cancellation_during_backoff_stops_the_next_attempt() {
        let stopped = std::cell::Cell::new(false);
        let mut calls = 0;
        let result = retry(|| calls += 1, |_| true, || stopped.get(), |_| stopped.set(true));
        assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
        assert_eq!(calls, 1);
    }
}
