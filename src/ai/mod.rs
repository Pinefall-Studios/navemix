//! AI provider abstraction, subscription CLI bridges, conversational assistant, and Expert Mode.

pub mod assistant;
pub mod expert;
pub mod providers;
pub mod subscriptions;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{NaveMixError, Result};
use crate::storage::AISettings;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
}

#[derive(Debug, Clone)]
pub struct LlmReply {
    pub stop_reason: String, // "end_turn" | "tool_use" | "max_tokens" | "refusal"
    pub content: Vec<Value>, // Anthropic-style blocks: text, thinking, tool_use
    pub usage: TokenUsage,
}

pub type EventCallback = Arc<dyn Fn(&str, Value) + Send + Sync>;
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait LlmProvider: Send + Sync {
    fn name(&self) -> &str;
    fn model(&self) -> &str;

    fn info(&self) -> Value {
        json!({
            "provider": self.name(),
            "model": self.model(),
            "ready": true,
            "is_demo": false,
        })
    }

    // Offline rules can inspect the actual channel objects without parsing a formatted prompt.
    fn local_reply(&self, _message: &str, _session: &crate::models::SessionSnapshot) -> Option<LlmReply> {
        None
    }

    fn create<'a>(
        &'a self,
        system: &'a str,
        tools: &'a [Value],
        messages: &'a [Value],
        on_event: Option<EventCallback>,
    ) -> BoxFuture<'a, Result<LlmReply>>;
}

pub async fn resolve_provider(
    env: &HashMap<String, String>,
    settings: &AISettings,
    allow_subscription_autodetect: bool,
) -> Result<Arc<dyn LlmProvider>> {
    let key_for = |name: &str| -> String {
        settings
            .api_keys
            .get(name)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| env.get(name).filter(|s| !s.trim().is_empty()))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    let saved_p = settings.provider.trim().to_ascii_lowercase();
    let env_p = env
        .get("NAVEMIX_PROVIDER")
        .or_else(|| env.get("HOLYSOUND_PROVIDER"))
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    let raw_choice = if !saved_p.is_empty() && saved_p != "auto" {
        saved_p
    } else if !env_p.is_empty() {
        env_p
    } else {
        "auto".to_string()
    };

    let model_override = if !settings.model.trim().is_empty() {
        settings.model.trim().to_string()
    } else {
        env.get("NAVEMIX_MODEL")
            .or_else(|| env.get("HOLYSOUND_MODEL"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    let mut choice = match raw_choice.as_str() {
        "claude" | "claude-sub" | "claude-pro" | "claude-max" | "claude-cli" => "claude-subscription",
        "chatgpt" | "chatgpt-sub" | "chatgpt-plus" | "chatgpt-pro" | "codex" => "chatgpt-subscription",
        "agy" | "antigravity" | "antigravity-sub" | "antigravity-subscription" | "antigravity-cli" => "antigravity-cli",
        "google" | "google-sub" | "gemini-sub" | "gemini-cli" => "google-subscription",
        "gloo-ai" => "gloo",
        other => other,
    }
    .to_string();

    if choice == "auto" {
        if !key_for("ANTHROPIC_API_KEY").is_empty() {
            choice = "anthropic".into();
        } else if !key_for("OPENAI_API_KEY").is_empty() {
            choice = "openai".into();
        } else if !key_for("GEMINI_API_KEY").is_empty() {
            choice = "gemini".into();
        } else if !key_for("GLOO_API_KEY").is_empty() {
            choice = "gloo".into();
        } else if !key_for("OPENROUTER_API_KEY").is_empty() {
            choice = "openrouter".into();
        } else if allow_subscription_autodetect {
            let subs = subscriptions::detect_subscriptions(false).await;
            if subs.get("antigravity-cli").map(|s| s.logged_in).unwrap_or(false) {
                choice = "antigravity-cli".into();
            } else if subs.get("claude-subscription").map(|s| s.logged_in).unwrap_or(false) {
                choice = "claude-subscription".into();
            } else if subs.get("chatgpt-subscription").map(|s| s.logged_in).unwrap_or(false) {
                choice = "chatgpt-subscription".into();
            } else if subs.get("google-subscription").map(|s| s.logged_in).unwrap_or(false) {
                choice = "google-subscription".into();
            } else {
                choice = "demo".into();
            }
        } else {
            choice = "demo".into();
        }
    }

    let base_override = env.get("NAVEMIX_BASE_URL")
        .or_else(|| env.get("HOLYSOUND_BASE_URL"))
        .cloned();

    match choice.as_str() {
        "demo" => Ok(Arc::new(providers::DemoRuleProvider)),
        "claude-subscription" => Ok(Arc::new(subscriptions::ClaudeSubscriptionProvider::new(
            if model_override.is_empty() { "sonnet".into() } else { model_override },
            None,
        )?)),
        "chatgpt-subscription" => Ok(Arc::new(subscriptions::ChatGPTSubscriptionProvider::new(
            model_override,
            None,
        )?)),
        "antigravity-cli" => Ok(Arc::new(subscriptions::AntigravitySubscriptionProvider::new(
            if model_override.is_empty() { "gemini-4-carbon-medium".into() } else { model_override },
            None,
        )?)),
        "google-subscription" => Ok(Arc::new(subscriptions::GoogleSubscriptionProvider::new(
            model_override,
            None,
        )?)),
        "anthropic" => Ok(Arc::new(providers::AnthropicProvider::new(
            key_for("ANTHROPIC_API_KEY"),
            if model_override.is_empty() { "claude-sonnet-4-5".into() } else { model_override },
            base_override.unwrap_or_else(|| "https://api.anthropic.com".into()),
        )?)),
        "openai" => Ok(Arc::new(providers::OpenAICompatProvider::new(
            "openai",
            key_for("OPENAI_API_KEY"),
            if model_override.is_empty() { "gpt-4.1".into() } else { model_override },
            base_override.unwrap_or_else(|| "https://api.openai.com/v1".into()),
            Vec::new(),
            None,
            true,
        )?)),
        "gemini" => Ok(Arc::new(providers::OpenAICompatProvider::new(
            "gemini",
            key_for("GEMINI_API_KEY"),
            if model_override.is_empty() { "gemini-2.5-flash".into() } else { model_override },
            base_override.unwrap_or_else(|| "https://generativelanguage.googleapis.com/v1beta/openai".into()),
            Vec::new(),
            None,
            true,
        )?)),
        "openrouter" => Ok(Arc::new(providers::OpenAICompatProvider::new(
            "openrouter",
            key_for("OPENROUTER_API_KEY"),
            if model_override.is_empty() { "anthropic/claude-sonnet-4.5".into() } else { model_override },
            base_override.unwrap_or_else(|| "https://openrouter.ai/api/v1".into()),
            vec![
                ("HTTP-Referer".into(), "https://navemix.local".into()),
                ("X-Title".into(), "NaveMix".into()),
            ],
            None,
            true,
        )?)),
        "gloo" => {
            let trad = if !settings.gloo_tradition.trim().is_empty() {
                Some(settings.gloo_tradition.trim().to_string())
            } else {
                env.get("GLOO_TRADITION").filter(|s| !s.trim().is_empty()).cloned()
            };
            let extra = trad.map(|t| json!({ "tradition": t }));
            Ok(Arc::new(providers::OpenAICompatProvider::new(
                "gloo",
                key_for("GLOO_API_KEY"),
                if model_override.is_empty() { "gloo-anthropic-claude-sonnet-4.5".into() } else { model_override },
                base_override.unwrap_or_else(|| "https://platform.ai.gloo.com/ai/v2/guarded".into()),
                Vec::new(),
                extra,
                false,
            )?))
        }
        other => Err(NaveMixError::ProviderSetup(format!(
            "Unknown NAVEMIX_PROVIDER '{other}'. Choose: auto, antigravity-cli, claude-subscription, chatgpt-subscription, google-subscription, anthropic, openai, gemini, openrouter, gloo, or demo."
        ))),
    }
}
