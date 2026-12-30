//! One private playback owner per Live document. Its identity is obtained
//! from the main-frame claim, never from a field supplied by the command.
use super::{check_window, editor_claim, speech_only, Shell, State, WebviewWindow, LIVE, LIVE_CLOSE, WINDOW_ONLY};
use serde_json::Value;
use speech_server::NativeDuplex;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Document {
    generation: u64,
    player: Option<(String, Arc<NativeDuplex>)>,
}

#[derive(Default)]
pub(crate) struct Players(Mutex<Document>);

impl Players {
    fn generation(&self) -> Result<u64, String> {
        self.0.lock().map(|state| state.generation).map_err(|_| WINDOW_ONLY.to_owned())
    }

    fn get(&self, generation: u64, id: &str, start: bool) -> Result<Arc<NativeDuplex>, String> {
        let mut state = self.0.lock().map_err(|_| WINDOW_ONLY)?;
        if state.generation != generation || id.is_empty() {
            return Err(WINDOW_ONLY.into());
        }
        match &state.player {
            Some((owner, player)) if owner == id => Ok(player.clone()),
            None if start => {
                let player = Arc::new(NativeDuplex::new());
                state.player = Some((id.to_owned(), player.clone()));
                Ok(player)
            }
            _ => Err(WINDOW_ONLY.into()),
        }
    }

    // Bump generation even before a start finishes its asynchronous JS claim.
    // A late "pagehide" from a prior document must not close its successor.
    fn release(&self, id: Option<&str>) -> Option<Arc<NativeDuplex>> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(id), Some((owner, _))) = (id, &state.player) {
            if owner != id {
                return None;
            }
        }
        state.generation = state.generation.wrapping_add(1);
        state.player.take().map(|(_, player)| player)
    }

    pub(crate) fn invalidate(&self) {
        if let Some(player) = self.release(None) {
            tauri::async_runtime::spawn(async move { player.close().await });
        }
    }
}

#[tauri::command]
pub(crate) async fn live_duplex(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String, operation: String, body: Value,
) -> Result<Value, String> {
    check_window(&window, &shell)?;
    let players = &shell.players;
    let generation = players.generation()?;
    let claim = editor_claim(&window, &shell, LIVE, &call_id);
    speech_only(LIVE, claim, |session| async move {
        let player = players.get(generation, &session, operation == "start")?;
        // No owner lock is held across a pending read: stop can pre-empt next.
        let result = player.call(&operation, body).await?;
        if players.generation()? != generation {
            return Err(WINDOW_ONLY.into());
        }
        Ok(result)
    }).await
}

#[tauri::command]
pub(crate) async fn live_depart(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String,
) -> Result<(), String> {
    check_window(&window, &shell)?;
    let players = &shell.players;
    let claim = editor_claim(&window, &shell, LIVE_CLOSE, &call_id);
    speech_only(LIVE_CLOSE, claim, |session| async move {
        if let Some(player) = players.release(Some(&session)) {
            player.close().await;
        }
        Ok(())
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_document_cannot_reuse_or_revoke_a_player() {
        let players = Players::default();
        let first = players.generation().unwrap();
        assert!(players.get(first, "first", false).is_err());
        let active = players.get(first, "first", true).unwrap();
        let same = players.get(first, "first", false).unwrap();
        assert!(Arc::ptr_eq(&active, &same));
        assert!(players.get(first, "other", true).is_err());
        assert!(players.release(Some("other")).is_none());
        assert!(Arc::ptr_eq(&active, &players.release(Some("first")).unwrap()));
        assert!(players.get(first, "first", true).is_err());
        let next = players.generation().unwrap();
        let fresh = players.get(next, "second", true).unwrap();
        assert!(!Arc::ptr_eq(&active, &fresh));
        assert!(players.release(Some("first")).is_none());
        assert!(Arc::ptr_eq(&fresh, &players.get(next, "second", false).unwrap()));
        players.release(None);
        assert!(players.get(next, "second", true).is_err());
    }

    #[test]
    fn navigation_during_the_very_first_claim_is_also_final() {
        let players = Players::default();
        let pending = players.generation().unwrap();
        assert!(players.release(None).is_none());
        assert!(players.get(pending, "previous", true).is_err());
    }
}
