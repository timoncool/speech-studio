use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::engines::models;
use crate::AppState;

#[derive(PartialEq, Serialize)]
#[serde(tag = "provider", rename_all = "lowercase")]
pub(super) enum Recipient {
    Local {
        model: &'static str,
        #[serde(skip)]
        weights: PathBuf,
    },
    Server { address: String, model: String },
    OpenRouter { model: String },
}

const PROFILE: &str = "invalid_profile";
const CHANGED: &str = "recipient_changed";
const RESPONSE: &str = "invalid_response";

impl Recipient {
    pub(super) fn resolve(state: &AppState, provider: &str) -> Result<Self, &'static str> {
        let selection = models::try_load_selection(&state.models_root).map_err(|_| PROFILE)?;
        let model = |key: &str| {
            selection[key].as_str().map(str::trim)
                .filter(|id| !id.is_empty() && !id.contains(['\\', '\0']) && !id.starts_with('/')
                    && !id.contains(":/") && !id.contains(".."))
                .map(str::to_owned).ok_or(PROFILE)
        };
        match provider {
            "local" => {
                let weights = models::resolve_mt(&state.models_root, &selection).0;
                if !weights.is_file() || !state.llama_bin.is_file() {
                    return Err("local_model_missing");
                }
                Ok(Self::Local { model: "Gemma 4 12B", weights })
            }
            "server" => {
                let address = models::assistant_server_url(&selection).ok_or(PROFILE)?;
                let url = reqwest::Url::parse(address).map_err(|_| PROFILE)?;
                if url.path().contains('%') || url.path().split('/').any(|part| part.eq_ignore_ascii_case("mcp")) {
                    return Err(PROFILE);
                }
                Ok(Self::Server { address: address.into(), model: model("srv_llm")? })
            }
            "openrouter" => Ok(Self::OpenRouter { model: model("or_llm")? }),
            _ => Err(PROFILE),
        }
    }

    pub(super) async fn send(
        &self, state: &AppState, messages: Value, server_key: fn(&str) -> Option<String>,
    ) -> Result<String, &'static str> {
        let mut body = json!({"messages":messages});
        let server;
        let (provider, endpoint, key) = match self {
            Self::Local { weights, .. } => {
                let mut opts = dub_llm::ServerOpts::new(&state.llama_bin, weights)
                    .with_ubatch(models::sel_num(&state.models_root, "llama_ubatch").map(|v| v as u32));
                if crate::setup::llama_build() == acpp_server::asset::Build::Cpu {
                    opts.n_gpu_layers = 0;
                }
                server = tokio::task::spawn_blocking(move || dub_llm::LlamaServer::start(&opts))
                    .await.map_err(|_| "local_start")?.map_err(|_| "local_start")?;
                ("local", format!("{}/v1/chat/completions", dub_llm::server_base(&server.base_url())), None)
            }
            Self::Server { address, model } => {
                body["model"] = json!(model);
                let base = dub_llm::server_base(address);
                let key = server_key(address);
                ("server", format!("{base}/v1/chat/completions"), key)
            }
            Self::OpenRouter { model } => {
                body["model"] = json!(model);
                body["provider"] = json!({"allow_fallbacks":false});
                let key = models::openrouter_key().ok_or("missing_key")?;
                ("openrouter", "https://openrouter.ai/api/v1/chat/completions".into(), Some(key))
            }
        };
        let builder = if provider == "openrouter" {
            dub_llm::net::async_builder()
        } else {
            reqwest::Client::builder().no_proxy()
        };
        let client = builder.redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(90))
            .build().map_err(|_| "client_error")?;
        let mut request = client.post(endpoint).header("Content-Type", "application/json").body(body.to_string());
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        tokio::task::yield_now().await;
        if Self::resolve(state, provider).as_ref() != Ok(self) {
            return Err(CHANGED);
        }
        let mut response = request.send().await.map_err(|_| "send_failed")?;
        if !response.status().is_success() {
            return Err("provider_rejected");
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "read_failed")? {
            if bytes.len() + chunk.len() > 65536 {
                return Err(RESPONSE);
            }
            bytes.extend_from_slice(&chunk);
        }
        let result: Value = serde_json::from_slice(&bytes).map_err(|_| RESPONSE)?;
        let choice = &result["choices"][0];
        if !result["error"].is_null() || !choice["message"]["tool_calls"].is_null()
            || !matches!(choice["finish_reason"].as_str(), None | Some("stop"))
        {
            return Err(RESPONSE);
        }
        choice["message"]["content"].as_str().map(str::to_owned).ok_or(RESPONSE)
    }
}
