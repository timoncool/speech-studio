use super::*;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pair {
    ids: [String; 2],
}

impl References {
    #[cfg(test)]
    pub(in crate::voices) fn expire(&self, id: &str) {
        self.access(id, |entry| {
            entry.deadline = std::time::Instant::now();
            Ok(())
        }).unwrap();
    }

    pub(crate) async fn reveal(
        State(state): State<AppState>,
        uri: axum::http::Uri,
        body: Result<Json<Pair>, axum::extract::rejection::JsonRejection>,
    ) -> Response {
        let owner = crate::app::current_actor();
        if !owner.starts_with("window:") {
            return refuse(StatusCode::FORBIDDEN, "transfer_window_only", "window");
        }
        let Ok(Json(Pair { ids: [left, right] })) = body else {
            return bad(t!("voice-ref-invalid"));
        };
        if uri.query().is_some() || left == right {
            return bad(t!("voice-ref-invalid"));
        }
        let p = paths(&state);
        let result = tokio::task::spawn_blocking(move || {
            voice_transfer::compare::reveal(&p, &owner, [&left, &right])
        }).await;
        let mut response = match result {
            Ok(Ok(value)) => Json(value).into_response(),
            Ok(Err(error)) if error == lib::CHANGED => reference_error(t!("voice-transfer-gone")),
            Ok(Err(error)) => reference_error(error),
            Err(error) => reference_error(error.to_string()),
        };
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}
