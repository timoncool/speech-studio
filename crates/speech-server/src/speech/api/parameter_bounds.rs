use crate::engines::{self, tts_host::{Params, SEED_RANGE}};
use serde_json::Value;

pub(crate) struct SamplingArgs {
    pub seed: Option<u64>,
    pub temperature: Option<f64>,
    pub top_k: Option<u32>,
    pub top_p: Option<f64>,
    pub max_tokens: Option<u32>,
    pub steps: Option<u32>,
}

impl Params {
    pub(crate) fn checked_sampling(body: &Value, engine: Option<&str>) -> Result<SamplingArgs, String> {
        // Internal one-call requests use null for omitted overrides.
        let supplied = |key: &str| body.get(key).filter(|v| !v.is_null());
        let integer = |key: &str, min: u64, max: u64| {
            supplied(key).map(|v| {
                v.as_u64().filter(|n| (min..=max).contains(n))
                    .ok_or_else(|| format!("{key} must be an integer in {min}..={max}"))
            }).transpose()
        };
        let number = |key: &str, min: f64, max: f64| {
            supplied(key).map(|v| {
                v.as_f64().filter(|n| (min..=max).contains(n))
                    .ok_or_else(|| format!("{key} must be a number in {min}..={max}"))
            }).transpose()
        };
        let mut token_limit = engines::MAX_TOKENS_LIMIT;
        if supplied("max_tokens").is_some() {
            if let Some(spec) = engine.and_then(engines::get)
                .and_then(|e| e.params.into_iter().find(|spec| spec.key == "max_tokens"))
            {
                token_limit = token_limit.min(spec.max as u32);
            }
        }
        Ok(SamplingArgs {
            seed: integer("seed", 0, SEED_RANGE - 1)?,
            temperature: number("temperature", 0.05, 2.0)?,
            top_k: integer("top_k", 1, 500)?.map(|n| n as u32),
            top_p: number("top_p", 0.05, 1.0)?,
            max_tokens: integer("max_tokens", 0, u64::from(token_limit))?.map(|n| n as u32),
            steps: integer("steps", 1, 32)?.map(|n| n as u32),
        })
    }
}
