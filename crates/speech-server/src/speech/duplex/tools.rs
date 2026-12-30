use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::oneshot;

#[cfg(test)]
mod tests;

pub(super) struct Dispatcher(pub(super) Option<(Handle, PathBuf)>);

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Guide {
    topic: String,
}

pub(super) enum Pending {
    Refused(&'static str),
    Running {
        deadline: Instant,
        answer: oneshot::Receiver<Result<String, &'static str>>,
    },
}

impl Dispatcher {
    pub(super) fn start(&self, name: &str, arguments: &str) -> Pending {
        // Only built-in documentation can be read without action confirmation.
        if name != "studio_guide" { return Pending::Refused("tool_denied"); }
        let Some((runtime, root)) = &self.0 else { return Pending::Refused("tools_disabled"); };
        if arguments.len() > 4096 { return Pending::Refused("invalid_arguments"); }
        let Ok(guide) = serde_json::from_str::<Guide>(arguments) else {
            return Pending::Refused("invalid_arguments");
        };
        if !arguments.trim_start().starts_with('{') || guide.topic.len() > 128 {
            return Pending::Refused("invalid_arguments");
        }
        let root = root.clone();
        let (mut sender, answer) = oneshot::channel();
        let deadline = Instant::now() + Duration::from_secs(5);
        runtime.spawn(async move {
            tokio::select! {
                biased;
                _ = sender.closed() => return,
                _ = tokio::time::sleep_until(deadline.into()) => return,
                result = crate::app::duplex_guide(root, &guide.topic) => {
                    let _ = sender.send(result);
                }
            }
        });
        Pending::Running { deadline, answer }
    }
}

impl Pending {
    pub(super) fn poll(&mut self) -> Option<String> {
        let result = match self {
            Self::Refused(reason) => Err(*reason),
            Self::Running { deadline, .. } if Instant::now() >= *deadline => Err("tool_timeout"),
            Self::Running { answer, .. } => match answer.try_recv() {
                Ok(result) => result,
                Err(oneshot::error::TryRecvError::Empty) => return None,
                Err(oneshot::error::TryRecvError::Closed) => Err("tool_failed"),
            },
        };
        Some(match result {
            Err(reason) => format!("Error: {reason}"),
            Ok(mut text) => {
                if text.len() > 4096 {
                    let mut end = 4093;
                    while !text.is_char_boundary(end) { end -= 1; }
                    text.truncate(end);
                    text.push_str("...");
                }
                text
            }
        })
    }
}
