use super::*;
use crate::integrations::{cloud::Client, google_tts};
use crate::platform::credentials::CredentialSource;
use dub_llm::openrouter::{KeyCheck, OpenRouter};
use std::time::Duration;
use vs_providers::{Provider, ProviderError};

#[derive(Clone, Copy)]
enum Service {
    OpenRouter,
    Google,
    Catalog(Provider),
}

impl Service {
    fn credential(self) -> Option<(String, CredentialSource)> {
        match self {
            Self::OpenRouter => credentials::openrouter_api_key(),
            Self::Google => credentials::google_api_key(),
            Self::Catalog(provider) => credentials::provider_key(provider),
        }
    }
}

#[derive(serde::Serialize, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Status {
    Valid,
    Rejected,
    Unknown,
    Missing,
}

fn invalid_key(message: &str) -> bool {
    matches!(message.trim().trim_end_matches('.').to_ascii_lowercase().as_str(),
        "invalid api key" | "api key is invalid" | "api key revoked" | "api key has been revoked"
        | "api key expired" | "api key has expired")
}

fn router_status(check: KeyCheck) -> Status {
    match check {
        KeyCheck::Accepted(data) if data.get("error").is_none()
            && (data["usage"].is_number() || data["label"].is_string()) => Status::Valid,
        KeyCheck::Rejected(detail) => {
            if detail.starts_with("401 Unauthorized:") {
                return Status::Rejected;
            }
            if let Some(body) = detail.strip_prefix("403 Forbidden: ") {
                if invalid_key(body) || serde_json::from_str::<Value>(body).is_ok_and(|value| {
                    value.pointer("/error/message").and_then(Value::as_str).is_some_and(invalid_key)
                }) {
                    return Status::Rejected;
                }
            }
            Status::Unknown
        }
        _ => Status::Unknown,
    }
}

fn balance_status(result: Result<Option<f64>, ProviderError>) -> Status {
    match result {
        Ok(Some(_)) => Status::Valid,
        Err(ProviderError::Refused(reason)) if reason == "Runware answered 401 Unauthorized"
            || reason.starts_with("401 Unauthorized:")
            || reason.ends_with(" (invalidApiKey)")
            || reason.ends_with(" (invalidAPIKey)")
            || reason.ends_with(" (apiKeyRevoked)")
            || invalid_key(reason.strip_suffix(" ()").unwrap_or(&reason)) => Status::Rejected,
        // fal also returns None for keys without billing permissions.
        _ => Status::Unknown,
    }
}

fn probe(service: Service, key: &str) -> Status {
    match service {
        Service::OpenRouter => match OpenRouter::new(Some(key.to_owned())).and_then(|client| client.check_key()) {
            Ok(check) => router_status(check),
            Err(_) => Status::Unknown,
        },
        Service::Google => {
            let Ok(client) = google_tts::Client::new(key.to_owned()) else {
                return Status::Unknown;
            };
            match client.check_key() {
                Ok(google_tts::KeyAccess::Valid) => Status::Valid,
                Ok(google_tts::KeyAccess::Rejected) => Status::Rejected,
                Ok(google_tts::KeyAccess::Unknown) | Err(_) => Status::Unknown,
            }
        }
        Service::Catalog(provider) => {
            // Cloud::open creates the forms directory; call its balance transport directly.
            let Ok(client) = Client::new() else {
                return Status::Unknown;
            };
            tokio::runtime::Handle::current().block_on(async {
                match tokio::time::timeout(Duration::from_secs(20), client.balance(provider, key)).await {
                    Ok(result) => balance_status(result),
                    Err(_) => Status::Unknown,
                }
            })
        }
    }
}

fn check_current(
    mut read: impl FnMut() -> Option<(String, CredentialSource)>,
    check: impl FnOnce(&str) -> Status,
) -> Status {
    let Some(current) = read() else {
        return Status::Missing;
    };
    let status = check(&current.0);
    match read() {
        None => Status::Missing,
        Some(after) if after == current => status,
        Some(_) => Status::Unknown,
    }
}

pub(in crate::app) async fn check_key(AxPath(name): AxPath<String>) -> Response {
    check_with(&name, Service::credential, probe).await
}

async fn check_with(
    name: &str,
    read: fn(Service) -> Option<(String, CredentialSource)>,
    check: fn(Service, &str) -> Status,
) -> Response {
    let service = match name {
        "openrouter" => Service::OpenRouter,
        "google" => Service::Google,
        "fal" => Service::Catalog(Provider::Fal),
        "runware" => Service::Catalog(Provider::Runware),
        _ => return refuse(StatusCode::BAD_REQUEST, "unknown_provider", t!("cloud-unknown-provider", provider = "unknown")),
    };
    let task = tokio::task::spawn_blocking(move || {
        check_current(|| read(service), |key| check(service, key))
    });
    let status = match tokio::time::timeout(Duration::from_secs(25), task).await {
        Ok(Ok(status)) => status,
        _ => Status::Unknown,
    };
    Json(json!({ "status": status })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::{to_bytes, Body}, http::Request, routing::post, Router};
    use tower::ServiceExt;

    #[test]
    fn only_the_same_effective_key_gets_the_result() {
        use CredentialSource::*;
        assert_eq!(check_current(|| None, |_| panic!("unexpected probe")), Status::Missing);
        for (after, expected) in [
            (None, Status::Missing),
            (Some(("replacement".into(), LocalStore)), Status::Unknown),
            (Some(("original".into(), Environment)), Status::Unknown),
            (Some(("original".into(), LocalStore)), Status::Rejected),
        ] {
            let mut reads = [Some(("original".into(), LocalStore)), after].into_iter();
            assert_eq!(check_current(|| reads.next().unwrap(), |_| Status::Rejected), expected);
        }
    }

    #[test]
    fn ambiguous_or_transient_failures_are_not_key_refusals() {
        use ProviderError::*;
        assert_eq!(balance_status(Ok(Some(0.0))), Status::Valid);
        assert_eq!(balance_status(Ok(None)), Status::Unknown);
        for error in [
            Network("401 Unauthorized: invalid API key".into()),
            Busy("429 quota".into()),
            Refused("Runware answered 403 Forbidden".into()),
            Refused("Insufficient credits (insufficientFunds)".into()),
        ] {
            assert_eq!(balance_status(Err(error)), Status::Unknown);
        }
        for reason in ["Runware answered 401 Unauthorized", "Denied (invalidApiKey)", "Invalid API key."] {
            assert_eq!(balance_status(Err(Refused(reason.into()))), Status::Rejected);
        }
        assert_eq!(router_status(KeyCheck::Accepted(json!({}))), Status::Unknown);
        assert_eq!(router_status(KeyCheck::Rejected("403 Forbidden: quota".into())), Status::Unknown);
        assert_eq!(router_status(KeyCheck::Rejected(
            r#"403 Forbidden: {"error":{"message":"API key revoked"}}"#.into()
        )), Status::Rejected);
    }

    #[tokio::test]
    async fn key_check_only_returns_status() {
        async fn fixture(AxPath(name): AxPath<String>) -> Response {
            check_with(
                &name,
                |service| match service {
                    Service::Google => None,
                    _ => Some(("private-key".into(), CredentialSource::Environment)),
                },
                |service, key| match service {
                    Service::OpenRouter => router_status(KeyCheck::Rejected(format!("401 Unauthorized: {key}"))),
                    Service::Catalog(Provider::Fal) => balance_status(Ok(Some(0.0))),
                    Service::Catalog(Provider::Runware) => balance_status(Err(ProviderError::Network(key.into()))),
                    _ => panic!("unexpected probe"),
                },
            ).await
        }
        let router = Router::new().route("/cloud/keys/{provider}/check", post(fixture));
        for (provider, status) in [
            ("google", "missing"), ("openrouter", "rejected"), ("fal", "valid"), ("runware", "unknown"),
        ] {
            let request = Request::post(format!("/cloud/keys/{provider}/check")).body(Body::empty()).unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"status":status}));
        }
    }
}
