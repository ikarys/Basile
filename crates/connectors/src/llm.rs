use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use llm_providers_connector::{ChatRequest, Delta, Endpoint, list_models, stream};

pub use llm_providers_connector::{Completion, ReasoningEffort};

/// Settings of the `OpenAI`-compatible gateway.
#[derive(Clone)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub max_tokens: u32,
    /// How long one completion may take before it is abandoned.
    pub timeout: Duration,
    /// Effort sent with the investigation plan call; none sends no `reasoning_effort` field.
    pub plan_effort: Option<ReasoningEffort>,
}

impl std::fmt::Debug for LlmConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmConfig")
            .field("base_url", &self.base_url)
            .field(
                "api_key",
                &self.api_key.as_ref().map(|_| "<redacted>".to_string()),
            )
            .field("model", &self.model)
            .field("max_tokens", &self.max_tokens)
            .field("timeout", &self.timeout)
            .field("plan_effort", &self.plan_effort)
            .finish()
    }
}

/// A client for one `OpenAI`-compatible gateway.
#[derive(Clone, Debug)]
pub struct Llm {
    config: LlmConfig,
}

impl Llm {
    /// Create a client from gateway settings.
    pub fn new(config: LlmConfig) -> Llm {
        Llm { config }
    }

    /// The gateway base URL.
    pub fn base_url(&self) -> &str {
        &self.config.base_url
    }

    /// The configured model id.
    pub fn model(&self) -> &str {
        &self.config.model
    }

    /// The effort configured for the investigation plan call.
    pub fn plan_effort(&self) -> Option<ReasoningEffort> {
        self.config.plan_effort
    }

    /// Model ids served by the gateway.
    pub async fn models(&self) -> anyhow::Result<Vec<String>> {
        let config = self.config.clone();
        let endpoint = Endpoint {
            base_url: config.base_url,
            api_key: config.api_key,
        };

        tokio::task::spawn_blocking(move || list_models(&endpoint))
            .await
            .map_err(|e| anyhow::anyhow!("model list task failed: {e}"))?
            .map_err(|e| anyhow::anyhow!("list models: {e}"))
            .map(|models| models.into_iter().map(|m| m.id).collect())
    }

    /// One chat completion. Fails after the configured timeout. `effort` none sends no
    /// `reasoning_effort` field, so the model thinks at its own default.
    pub async fn chat(
        &self,
        system: &str,
        messages: Vec<serde_json::Value>,
        tools: serde_json::Value,
        effort: Option<ReasoningEffort>,
    ) -> anyhow::Result<Completion> {
        let config = self.config.clone();
        let timeout = config.timeout;
        let system = system.to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_task = stop.clone();
        // A reasoning model can think for a minute before its first token: without these two
        // lines a slow call and a hung server look the same. Never the prompt or the answer.
        let model = config.model.clone();
        let started = std::time::Instant::now();
        tracing::info!(%model, "model call started");

        let handle = tokio::task::spawn_blocking(move || {
            let endpoint = Endpoint {
                base_url: config.base_url,
                api_key: config.api_key,
            };
            let req = ChatRequest {
                model: config.model.as_str(),
                system_prompt: system.as_str(),
                messages: &messages,
                tools: &tools,
                max_tokens: config.max_tokens,
                reasoning_effort: effort,
                extra: &serde_json::Value::Null,
            };
            stream(&endpoint, &req, &stop_task, &mut |_: Delta| {})
        });

        let result = tokio::time::timeout(timeout, handle)
            .await
            .map_err(|_| {
                stop.store(true, Ordering::SeqCst);
                anyhow::anyhow!("model did not answer within {} s", timeout.as_secs())
            })
            .and_then(|joined| joined.map_err(|e| anyhow::anyhow!("model task failed: {e}")))
            .and_then(|answered| answered.map_err(|e| anyhow::anyhow!("model: {e}")));
        let outcome = if result.is_ok() { "ok" } else { "error" };
        metrics::counter!("basile_llm_calls_total", "model" => model.clone(), "outcome" => outcome)
            .increment(1);
        metrics::histogram!("basile_llm_call_duration_seconds", "model" => model.clone())
            .record(started.elapsed().as_secs_f64());
        let completion = result?;
        for (kind, tokens) in [
            ("prompt", completion.prompt_tokens),
            ("completion", completion.completion_tokens),
        ] {
            metrics::counter!("basile_llm_tokens_total", "model" => model.clone(), "type" => kind)
                .increment(tokens);
        }
        tracing::info!(
            %model,
            seconds = started.elapsed().as_secs(),
            prompt_tokens = completion.prompt_tokens,
            completion_tokens = completion.completion_tokens,
            "model call finished"
        );

        Ok(completion)
    }
}

/// Extract a JSON object from model text.
pub fn extract_json(text: &str) -> Option<serde_json::Value> {
    let object = |s: &str| {
        serde_json::from_str::<serde_json::Value>(s.trim())
            .ok()
            .filter(serde_json::Value::is_object)
    };
    let fenced = || {
        let after = &text[text.find("```")? + 3..];
        let body = after.strip_prefix("json").unwrap_or(after);
        object(&body[..body.find("```")?])
    };
    let braces = || object(text.get(text.find('{')?..=text.rfind('}')?)?);
    object(text).or_else(fenced).or_else(braces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_plain_object() {
        assert_eq!(extract_json(r#"{"a":1}"#), Some(json!({ "a": 1 })));
    }

    #[test]
    fn extract_fenced_json_block() {
        let text = "Here is the answer:\n```json\n{\"a\":1}\n```\nDone.";
        assert_eq!(extract_json(text), Some(json!({ "a": 1 })));
    }

    #[test]
    fn extract_prose_then_object() {
        let text = "Result: {\"a\":1} end";
        assert_eq!(extract_json(text), Some(json!({ "a": 1 })));
    }

    #[test]
    fn extract_invalid_text_returns_none() {
        assert_eq!(extract_json("no json"), None);
    }

    #[test]
    fn extract_json_array_alone_returns_none() {
        assert_eq!(extract_json("[1,2]"), None);
    }

    #[test]
    fn config_debug_redacts_api_key() {
        let config = LlmConfig {
            base_url: "http://example.test".into(),
            api_key: Some("secret-key".into()),
            model: "model".into(),
            max_tokens: 10,
            timeout: Duration::from_secs(1),
            plan_effort: None,
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("secret-key"));
        assert!(debug.contains("<redacted>"));
    }
}
