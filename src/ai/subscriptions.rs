//! Official subscription-backed CLI providers for Claude (Pro/Max), ChatGPT (Plus/Pro), and Google (Gemini).
//!
//! Uses strictly documented, sanctioned CLI flags with coding/shell tools disabled or read-only,
//! process kill-on-drop safety, strict timeouts, and parallel cached sign-in status checks.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::ai::{BoxFuture, EventCallback, LlmProvider, LlmReply, TokenUsage};
use crate::error::{NaveMixError, Result};
use crate::storage::user_home_dir;

const SUBSCRIPTION_TIMEOUT: Duration = Duration::from_secs(180);
const STATUS_CACHE_TTL: Duration = Duration::from_secs(10);

pub fn envelope_json_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["thinking", "reply", "tool_name", "tool_input_json"],
        "properties": {
            "thinking": { "type": ["string", "null"] },
            "reply": { "type": "string" },
            "tool_name": { "type": ["string", "null"] },
            "tool_input_json": { "type": ["string", "null"] }
        }
    })
}

pub fn provider_catalog() -> Vec<Value> {
    vec![
        json!({
            "id": "claude-subscription",
            "ecosystem": "claude",
            "mode": "subscription",
            "label": "Claude Subscription",
            "subtitle": "Claude Pro, Max, or Team via Claude Code",
            "default_model": "sonnet",
            "models": [
                { "id": "", "label": "Account default" },
                { "id": "sonnet", "label": "Claude Sonnet (Balanced — Recommended)" },
                { "id": "opus", "label": "Claude Opus (Deepest Reasoning)" },
                { "id": "haiku", "label": "Claude Haiku (Fastest)" }
            ],
            "install_cmd": "curl -fsSL https://claude.ai/install.sh | bash",
            "login_cmd": "claude auth login",
            "logout_cmd": "claude auth logout"
        }),
        json!({
            "id": "anthropic",
            "ecosystem": "claude",
            "mode": "api",
            "label": "Anthropic API Key",
            "subtitle": "Pay-as-you-go Anthropic Console key",
            "env_var": "ANTHROPIC_API_KEY",
            "default_model": "claude-sonnet-4-5",
            "models": [
                { "id": "claude-sonnet-4-5", "label": "Claude Sonnet 4.5 (Recommended)" },
                { "id": "claude-opus-4-1", "label": "Claude Opus 4.1" },
                { "id": "claude-haiku-4-5", "label": "Claude Haiku 4.5" }
            ]
        }),
        json!({
            "id": "chatgpt-subscription",
            "ecosystem": "chatgpt",
            "mode": "subscription",
            "label": "ChatGPT Subscription",
            "subtitle": "ChatGPT Plus, Pro, or Team via OpenAI Codex",
            "default_model": "",
            "models": [
                { "id": "", "label": "Account default (Recommended)" },
                { "id": "gpt-5.4", "label": "GPT-5.4" },
                { "id": "gpt-5.4-mini", "label": "GPT-5.4 Mini (Fast)" },
                { "id": "gpt-5.3-codex", "label": "GPT-5.3 Codex" }
            ],
            "install_cmd": "npm install -g @openai/codex",
            "login_cmd": "codex login",
            "logout_cmd": "codex logout"
        }),
        json!({
            "id": "openai",
            "ecosystem": "chatgpt",
            "mode": "api",
            "label": "OpenAI API Key",
            "subtitle": "Pay-as-you-go OpenAI Platform key",
            "env_var": "OPENAI_API_KEY",
            "default_model": "gpt-4.1",
            "models": [
                { "id": "gpt-4.1", "label": "GPT-4.1 (Recommended)" },
                { "id": "gpt-4.1-mini", "label": "GPT-4.1 Mini (Fast)" },
                { "id": "o4-mini", "label": "o4-mini (Reasoning)" }
            ]
        }),
        json!({
            "id": "antigravity-cli",
            "ecosystem": "google",
            "mode": "subscription",
            "label": "Google Antigravity CLI",
            "subtitle": "Google account subscription via official Antigravity CLI (`agy`)",
            "default_model": "gemini-4-carbon-medium",
            "models": [
                { "id": "", "label": "Account default" },
                { "id": "gemini-4-carbon-medium", "label": "Gemini 4 Carbon Medium (Fast — Recommended)" },
                { "id": "gemini-4-neon-medium", "label": "Gemini 4 Neon Medium (Flagship)" },
                { "id": "gemini-4-neon-high", "label": "Gemini 4 Neon High (Deep Reasoning)" },
                { "id": "gemini-4-hydrogen-medium", "label": "Gemini 4 Hydrogen Medium" },
                { "id": "claude-sonnet-5-5-medium", "label": "Claude Sonnet 5.5 (via Antigravity)" },
                { "id": "claude-opus-5-5-medium", "label": "Claude Opus 5.5 (via Antigravity)" }
            ],
            "install_cmd": "curl -fsSL https://antigravity.google/install.sh | bash",
            "login_cmd": "agy login",
            "logout_cmd": "agy logout"
        }),
        json!({
            "id": "google-subscription",
            "ecosystem": "other",
            "mode": "subscription",
            "label": "Google Gemini CLI (Legacy)",
            "subtitle": "Google AI Pro / Workspace via `@google/gemini-cli` (`gemini`)",
            "default_model": "",
            "models": [
                { "id": "", "label": "Account default (Recommended)" },
                { "id": "gemini-2.5-pro", "label": "Gemini 2.5 Pro" },
                { "id": "gemini-2.5-flash", "label": "Gemini 2.5 Flash (Fast)" }
            ],
            "install_cmd": "npm install -g @google/gemini-cli",
            "login_cmd": "gemini"
        }),
        json!({
            "id": "gemini",
            "ecosystem": "google",
            "mode": "api",
            "label": "Google AI Studio API Key",
            "subtitle": "Free or paid Gemini API key (aistudio.google.com)",
            "env_var": "GEMINI_API_KEY",
            "default_model": "gemini-2.5-flash",
            "models": [
                { "id": "gemini-2.5-flash", "label": "Gemini 2.5 Flash (Recommended)" },
                { "id": "gemini-2.5-pro", "label": "Gemini 2.5 Pro" }
            ]
        }),
        json!({
            "id": "gloo",
            "ecosystem": "other",
            "mode": "api",
            "label": "Gloo AI Studio",
            "subtitle": "One key for Claude, GPT, Gemini & church-safe routing",
            "env_var": "GLOO_API_KEY",
            "default_model": "gloo-anthropic-claude-sonnet-4.5",
            "models": [
                { "id": "gloo-anthropic-claude-sonnet-4.5", "label": "Claude Sonnet via Gloo" },
                { "id": "auto", "label": "Gloo Auto Routing" }
            ]
        }),
        json!({
            "id": "openrouter",
            "ecosystem": "other",
            "mode": "api",
            "label": "OpenRouter",
            "subtitle": "Unified API across Claude, GPT, Gemini & open models",
            "env_var": "OPENROUTER_API_KEY",
            "default_model": "anthropic/claude-sonnet-4.5",
            "models": [
                { "id": "anthropic/claude-sonnet-4.5", "label": "Claude Sonnet 4.5" },
                { "id": "openai/gpt-4.1", "label": "GPT-4.1" },
                { "id": "google/gemini-2.5-pro", "label": "Gemini 2.5 Pro" }
            ]
        }),
        json!({
            "id": "demo",
            "ecosystem": "other",
            "mode": "local",
            "label": "Built-in Practice AI",
            "subtitle": "Offline deterministic sound tech — no login or API key",
            "default_model": "local-sound-tech-v1",
            "models": [{ "id": "local-sound-tech-v1", "label": "Built-in Local Sound Tech" }]
        }),
    ]
}

pub fn find_binary(name: &str) -> Option<PathBuf> {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            #[cfg(windows)]
            let candidates = [dir.join(format!("{name}.exe")), dir.join(format!("{name}.cmd"))];
            #[cfg(not(windows))]
            let candidates = [dir.join(name)];
            if let Some(binary) = candidates.into_iter().find(|path| path.is_file()) {
                return Some(binary);
            }
        }
    }
    let home = user_home_dir();
    [
        home.join(".local/bin").join(name),
        PathBuf::from("/opt/homebrew/bin").join(name),
        PathBuf::from("/usr/local/bin").join(name),
    ]
    .into_iter()
    .find(|extra| extra.is_file())
}

fn render_tool_contract(tools: &[Value]) -> String {
    if tools.is_empty() {
        return "Respond ONLY with ONE valid JSON object:\n{\"thinking\":null,\"reply\":\"<plain English reply>\",\"tool_name\":null,\"tool_input_json\":null}".into();
    }
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    let mut parts = vec![
        "IMPORTANT OUTPUT FORMAT:".to_string(),
        "You have NO filesystem or shell tools. Respond ONLY with ONE valid JSON object:".to_string(),
        r#"{"thinking":null,"reply":"<concise reply for the operator>","tool_name":"<one tool name or null>","tool_input_json":"<JSON string of tool input object, or null>"}"#.to_string(),
        format!("Allowed tool_name values: {} (or null).", names.join(", ")),
        "Choose only a listed tool. Encode its arguments as a JSON string in tool_input_json. With no tool, use JSON null for both tool fields. Always leave thinking null.".to_string(),
        "\nTool input schemas:".to_string(),
    ];
    for t in tools {
        parts.push(format!(
            "### {}\n{}\nSchema: {}",
            t["name"].as_str().unwrap_or("tool"),
            t["description"].as_str().unwrap_or(""),
            serde_json::to_string(&t["input_schema"]).unwrap_or_else(|_| "{}".into())
        ));
    }
    parts.join("\n")
}

fn render_transcript(messages: &[Value]) -> String {
    let mut out = Vec::new();
    for msg in messages {
        let role = msg["role"].as_str().unwrap_or("user").to_ascii_uppercase();
        if let Some(s) = msg["content"].as_str() {
            out.push(format!("[{role}]\n{s}"));
            continue;
        }
        if let Some(blocks) = msg["content"].as_array() {
            let mut chunks = Vec::new();
            for b in blocks {
                match b["type"].as_str().unwrap_or("") {
                    "text" => {
                        if let Some(t) = b["text"].as_str() {
                            chunks.push(t.to_string());
                        }
                    }
                    "tool_use" => chunks.push(format!(
                        "(Called tool {} with {})",
                        b["name"].as_str().unwrap_or(""),
                        serde_json::to_string(&b["input"]).unwrap_or_else(|_| "{}".into())
                    )),
                    "tool_result" => {
                        let tag = if b["is_error"].as_bool().unwrap_or(false) { "TOOL ERROR" } else { "TOOL RESULT" };
                        chunks.push(format!("[{tag}]\n{}", b["content"].as_str().unwrap_or("")));
                    }
                    _ => {}
                }
            }
            if !chunks.is_empty() {
                out.push(format!("[{role}]\n{}", chunks.join("\n")));
            }
        }
    }
    out.join("\n\n")
}

pub fn extract_json_object(raw: &str) -> Option<Value> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let fence_re = Regex::new(r"(?s)```(?:json)?\s*(\{.*?\})\s*```").expect("valid regex");
    if let Some(cap) = fence_re.captures(text)
        && let Ok(val) = serde_json::from_str::<Value>(&cap[1])
        && val.is_object()
    {
        return Some(val);
    }
    if let Ok(val) = serde_json::from_str::<Value>(text)
        && val.is_object()
    {
        return Some(val);
    }
    let starts: Vec<usize> = text.match_indices('{').map(|(i, _)| i).collect();
    for start in starts.into_iter().rev() {
        let cand = &text[start..];
        if let Some(end) = cand.rfind('}')
            && let Ok(val) = serde_json::from_str::<Value>(&cand[..=end])
            && val.is_object()
            && (val.get("reply").is_some() || val.get("tool_name").is_some())
        {
            return Some(val);
        }
    }
    None
}

pub fn envelope_to_reply(
    envelope: Option<Value>,
    fallback_text: &str,
    usage: TokenUsage,
    on_event: &Option<EventCallback>,
) -> LlmReply {
    let Some(env) = envelope else {
        let clean = if fallback_text.trim().is_empty() {
            "I couldn't parse a structured reply. Please try again."
        } else {
            fallback_text.trim()
        };
        if let Some(sink) = on_event {
            sink("text", json!(clean));
        }
        return LlmReply {
            stop_reason: "end_turn".into(),
            content: vec![json!({ "type": "text", "text": clean })],
            usage,
        };
    };

    let mut blocks = Vec::new();
    if let Some(th) = env["thinking"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(sink) = on_event {
            sink("thinking", json!(th));
        }
        blocks.push(json!({ "type": "thinking", "thinking": th }));
    }
    if let Some(rep) = env["reply"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(sink) = on_event {
            sink("text", json!(rep));
        }
        blocks.push(json!({ "type": "text", "text": rep }));
    }
    if let Some(tname) = env["tool_name"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(sink) = on_event {
            sink("tool", json!(tname));
        }
        let parsed_input = match &env["tool_input_json"] {
            Value::Object(_) => env["tool_input_json"].clone(),
            Value::String(s) if !s.trim().is_empty() => serde_json::from_str::<Value>(s)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({ "__raw__": s })),
            _ => json!({}),
        };
        blocks.push(json!({
            "type": "tool_use",
            "id": format!("sub_{}", &Uuid::new_v4().simple().to_string()[..10]),
            "name": tname,
            "input": parsed_input,
        }));
        return LlmReply { stop_reason: "tool_use".into(), content: blocks, usage };
    }
    if blocks.is_empty() {
        blocks.push(json!({ "type": "text", "text": "Ready whenever you are." }));
    }
    LlmReply { stop_reason: "end_turn".into(), content: blocks, usage }
}

async fn run_cli_with_stdin(
    binary: &PathBuf,
    args: &[String],
    stdin_text: &str,
    strip_envs: &[&str],
    cwd: Option<&PathBuf>,
) -> Result<(i32, String, String)> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for k in strip_envs {
        cmd.env_remove(k);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| NaveMixError::ProviderSetup(format!("Couldn't launch `{}`: {e}", binary.display())))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_text.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }

    let output = tokio::time::timeout(SUBSCRIPTION_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| NaveMixError::Provider("Subscription CLI request timed out. Try again.".into()))?
        .map_err(|e| NaveMixError::Provider(format!("CLI execution error: {e}")))?;

    Ok((
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    ))
}

// --- Claude Subscription (`claude -p`) ---

pub struct ClaudeSubscriptionProvider {
    binary: PathBuf,
    model: String,
}

impl ClaudeSubscriptionProvider {
    pub fn new(model: String, binary_override: Option<PathBuf>) -> Result<Self> {
        let binary = binary_override.or_else(|| find_binary("claude")).ok_or_else(|| {
            NaveMixError::ProviderSetup(
                "Claude Code CLI (`claude`) isn't installed yet. Install via `curl -fsSL https://claude.ai/install.sh | bash` and run `claude auth login`.".into(),
            )
        })?;
        Ok(Self {
            binary,
            model: if model.trim().is_empty() { "sonnet".into() } else { model.trim().to_string() },
        })
    }

    pub fn parse_output(stdout: &str, on_event: &Option<EventCallback>) -> Result<LlmReply> {
        let mut usage = TokenUsage::default();
        let mut envelope = None;
        let mut fallback = stdout.trim().to_string();
        if let Ok(outer) = serde_json::from_str::<Value>(stdout)
            && outer.is_object()
        {
            if outer["is_error"].as_bool().unwrap_or(false) {
                return Err(NaveMixError::Provider(
                    outer["result"].as_str().unwrap_or("Claude returned an error.").to_string(),
                ));
            }
            usage.input_tokens = outer["usage"]["input_tokens"].as_u64().unwrap_or(0);
            usage.output_tokens = outer["usage"]["output_tokens"].as_u64().unwrap_or(0);
            usage.cache_read_tokens = outer["usage"]["cache_read_input_tokens"].as_u64().unwrap_or(0);
            if outer["structured_output"].is_object() {
                envelope = Some(outer["structured_output"].clone());
            } else if let Some(res) = outer["result"].as_str() {
                fallback = res.to_string();
                envelope = extract_json_object(res);
            }
        } else {
            envelope = extract_json_object(stdout);
        }
        Ok(envelope_to_reply(envelope, &fallback, usage, on_event))
    }
}

impl LlmProvider for ClaudeSubscriptionProvider {
    fn name(&self) -> &str {
        "claude-subscription"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn info(&self) -> Value {
        json!({
            "provider": "claude-subscription",
            "model": self.model,
            "ready": true,
            "is_demo": false,
            "mode": "subscription",
            "label": "Claude Subscription",
        })
    }

    fn create<'a>(
        &'a self,
        system: &'a str,
        tools: &'a [Value],
        messages: &'a [Value],
        on_event: Option<EventCallback>,
    ) -> BoxFuture<'a, Result<LlmReply>> {
        Box::pin(async move {
            let full_system = format!("{system}\n\n{}", render_tool_contract(tools));
            let prompt = render_transcript(messages);
            let mut args = vec![
                "-p".into(),
                "--output-format".into(),
                "json".into(),
                "--no-session-persistence".into(),
                "--tools".into(),
                String::new(),
                "--strict-mcp-config".into(),
                "--system-prompt".into(),
                full_system,
                "--json-schema".into(),
                serde_json::to_string(&envelope_json_schema()).unwrap_or_default(),
            ];
            if !self.model.is_empty() {
                args.push("--model".into());
                args.push(self.model.clone());
            }

            let (code, stdout, stderr) =
                run_cli_with_stdin(&self.binary, &args, &prompt, &["ANTHROPIC_API_KEY"], None).await?;
            if code != 0 {
                let err = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
                let low = err.to_ascii_lowercase();
                if ["not logged in", "login", "authentication", "unauthorized", "auth"]
                    .iter()
                    .any(|w| low.contains(w))
                {
                    return Err(NaveMixError::ProviderSetup(
                        "Sign in to your Claude subscription first (run `claude auth login` or click Sign in in Browser).".into(),
                    ));
                }
                return Err(NaveMixError::Provider(format!(
                    "Claude subscription error: {}",
                    &err[..err.len().min(350)]
                )));
            }
            Self::parse_output(&stdout, &on_event)
        })
    }
}

// --- ChatGPT Subscription (`codex exec`) ---

pub struct ChatGPTSubscriptionProvider {
    binary: PathBuf,
    model: String,
}

impl ChatGPTSubscriptionProvider {
    pub fn new(model: String, binary_override: Option<PathBuf>) -> Result<Self> {
        let binary = binary_override.or_else(|| find_binary("codex")).ok_or_else(|| {
            NaveMixError::ProviderSetup(
                "OpenAI Codex CLI (`codex`) isn't installed yet. Install via `npm install -g @openai/codex` and run `codex login`.".into(),
            )
        })?;
        Ok(Self { binary, model: model.trim().to_string() })
    }

    pub fn parse_codex_output(stdout_jsonl: &str, final_file_text: Option<&str>, on_event: &Option<EventCallback>) -> LlmReply {
        let mut usage = TokenUsage::default();
        let mut last_agent = String::new();
        for line in stdout_jsonl.lines() {
            let trimmed = line.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<Value>(trimmed) else { continue };
            match ev["type"].as_str().unwrap_or("") {
                "turn.completed" => {
                    usage.input_tokens += ev["usage"]["input_tokens"].as_u64().unwrap_or(0);
                    usage.output_tokens += ev["usage"]["output_tokens"].as_u64().unwrap_or(0);
                    usage.cache_read_tokens += ev["usage"]["cached_input_tokens"].as_u64().unwrap_or(0);
                }
                "item.completed" => {
                    let item = &ev["item"];
                    if item["type"] == "agent_message" && let Some(t) = item["text"].as_str() {
                        last_agent = t.to_string();
                    } else if item["type"] == "reasoning" && let Some(t) = item["text"].as_str() && let Some(sink) = on_event {
                        sink("thinking", json!(t));
                    }
                }
                _ => {}
            }
        }
        let raw_final = final_file_text
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(last_agent.trim());
        envelope_to_reply(extract_json_object(raw_final), raw_final, usage, on_event)
    }
}

impl LlmProvider for ChatGPTSubscriptionProvider {
    fn name(&self) -> &str {
        "chatgpt-subscription"
    }
    fn model(&self) -> &str {
        if self.model.is_empty() { "ChatGPT default" } else { &self.model }
    }
    fn info(&self) -> Value {
        json!({
            "provider": "chatgpt-subscription",
            "model": self.model(),
            "ready": true,
            "is_demo": false,
            "mode": "subscription",
            "label": "ChatGPT Subscription",
        })
    }

    fn create<'a>(
        &'a self,
        system: &'a str,
        tools: &'a [Value],
        messages: &'a [Value],
        on_event: Option<EventCallback>,
    ) -> BoxFuture<'a, Result<LlmReply>> {
        Box::pin(async move {
            let full_prompt = format!(
                "[SYSTEM INSTRUCTIONS]\n{system}\n\n{}\n\n[CONVERSATION]\n{}",
                render_tool_contract(tools),
                render_transcript(messages)
            );
            let tmp = tempfile::Builder::new()
                .prefix("navemix_codex_")
                .tempdir()?;
            let schema_path = tmp.path().join("envelope.schema.json");
            let out_msg_path = tmp.path().join("last_message.json");
            std::fs::write(&schema_path, serde_json::to_string(&envelope_json_schema()).unwrap_or_default())?;

            let mut args = vec![
                "exec".into(),
                "--ephemeral".into(),
                "--skip-git-repo-check".into(),
                "--sandbox".into(),
                "read-only".into(),
                "--json".into(),
                "--output-schema".into(),
                schema_path.to_string_lossy().to_string(),
                "-o".into(),
                out_msg_path.to_string_lossy().to_string(),
                "-C".into(),
                tmp.path().to_string_lossy().to_string(),
            ];
            if !self.model.is_empty() {
                args.push("--model".into());
                args.push(self.model.clone());
            }
            args.push("-".into());

            let (code, stdout, stderr) =
                run_cli_with_stdin(&self.binary, &args, &full_prompt, &["OPENAI_API_KEY"], None).await?;
            if code != 0 {
                let err = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
                let low = err.to_ascii_lowercase();
                if ["not logged in", "login", "unauthorized", "sign in"]
                    .iter()
                    .any(|w| low.contains(w))
                {
                    return Err(NaveMixError::ProviderSetup(
                        "Sign in with your ChatGPT account first (run `codex login` or click Sign in in Browser).".into(),
                    ));
                }
                return Err(NaveMixError::Provider(format!(
                    "ChatGPT subscription error: {}",
                    &err[..err.len().min(350)]
                )));
            }
            let last_file = std::fs::read_to_string(&out_msg_path).ok();
            Ok(Self::parse_codex_output(&stdout, last_file.as_deref(), &on_event))
        })
    }
}

// --- Google Gemini Subscription (`gemini -p`) ---

pub struct GoogleSubscriptionProvider {
    binary: PathBuf,
    model: String,
}

impl GoogleSubscriptionProvider {
    pub fn new(model: String, binary_override: Option<PathBuf>) -> Result<Self> {
        let binary = binary_override.or_else(|| find_binary("gemini")).ok_or_else(|| {
            NaveMixError::ProviderSetup(
                "Google Gemini CLI (`gemini`) isn't installed yet. Install via `npm install -g @google/gemini-cli` and run `gemini` once to sign in.".into(),
            )
        })?;
        Ok(Self { binary, model: model.trim().to_string() })
    }

    pub fn parse_gemini_stream(stdout: &str, on_event: &Option<EventCallback>) -> LlmReply {
        let mut usage = TokenUsage::default();
        let mut chunks = Vec::new();
        for line in stdout.lines() {
            let trimmed = line.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<Value>(trimmed) else { continue };
            match ev["type"].as_str().unwrap_or("") {
                "message" if ev["role"] == "assistant" => {
                    if let Some(c) = ev["content"].as_str() {
                        chunks.push(c.to_string());
                    }
                }
                "result" => {
                    usage.input_tokens = ev["stats"]["input_tokens"].as_u64().unwrap_or(usage.input_tokens);
                    usage.output_tokens = ev["stats"]["output_tokens"].as_u64().unwrap_or(usage.output_tokens);
                }
                _ => {}
            }
        }
        let combined = if chunks.is_empty() { stdout.trim().to_string() } else { chunks.concat() };
        envelope_to_reply(extract_json_object(&combined), &combined, usage, on_event)
    }
}

impl LlmProvider for GoogleSubscriptionProvider {
    fn name(&self) -> &str {
        "google-subscription"
    }
    fn model(&self) -> &str {
        if self.model.is_empty() { "Gemini default" } else { &self.model }
    }
    fn info(&self) -> Value {
        json!({
            "provider": "google-subscription",
            "model": self.model(),
            "ready": true,
            "is_demo": false,
            "mode": "subscription",
            "label": "Google Subscription",
        })
    }

    fn create<'a>(
        &'a self,
        system: &'a str,
        tools: &'a [Value],
        messages: &'a [Value],
        on_event: Option<EventCallback>,
    ) -> BoxFuture<'a, Result<LlmReply>> {
        Box::pin(async move {
            let full_prompt = format!(
                "[SYSTEM INSTRUCTIONS]\n{system}\n\n{}\n\n[CONVERSATION]\n{}\n\nReturn ONLY the JSON object now.",
                render_tool_contract(tools),
                render_transcript(messages)
            );
            let tmp = tempfile::Builder::new().prefix("navemix_gemini_").tempdir()?;
            let mut args = vec![
                "-p".into(),
                "Follow the system instructions and conversation on stdin. Return ONLY the required JSON object.".into(),
                "--output-format".into(),
                "stream-json".into(),
                "--approval-mode".into(),
                "plan".into(),
                "--skip-trust".into(),
            ];
            if !self.model.is_empty() {
                args.push("--model".into());
                args.push(self.model.clone());
            }

            let cwd = tmp.path().to_path_buf();
            let (code, stdout, stderr) = run_cli_with_stdin(
                &self.binary,
                &args,
                &full_prompt,
                &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
                Some(&cwd),
            )
            .await?;

            if code != 0 {
                let err = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
                let low = err.to_ascii_lowercase();
                if low.contains("ineligibletiererror") || low.contains("unsupported_client") {
                    return Err(NaveMixError::ProviderSetup(
                        "Google returned IneligibleTierError for this Gemini CLI account tier. Switch the Google card to 'API Key' (free key at aistudio.google.com) or use an eligible Google AI Pro / Workspace plan.".into(),
                    ));
                }
                if ["login", "sign in", "auth", "credentials", "oauth"].iter().any(|w| low.contains(w)) {
                    return Err(NaveMixError::ProviderSetup(
                        "Sign in to your Google account first by running `gemini` once in Terminal.".into(),
                    ));
                }
                return Err(NaveMixError::Provider(format!(
                    "Google Gemini subscription error: {}",
                    &err[..err.len().min(350)]
                )));
            }
            Ok(Self::parse_gemini_stream(&stdout, &on_event))
        })
    }
}

// --- Google Antigravity CLI Subscription (`agy --output-format json --json-schema ...`) ---

pub struct AntigravitySubscriptionProvider {
    binary: PathBuf,
    model: String,
}

impl AntigravitySubscriptionProvider {
    pub fn new(model: String, binary_override: Option<PathBuf>) -> Result<Self> {
        let binary = binary_override.or_else(|| find_binary("agy")).ok_or_else(|| {
            NaveMixError::ProviderSetup(
                "Google Antigravity CLI (`agy`) isn't installed yet. Install it from https://antigravity.google and run `agy login`.".into(),
            )
        })?;
        Ok(Self {
            binary,
            model: model.trim().to_string(),
        })
    }

    pub fn parse_antigravity_output(
        stdout: &str,
        on_event: &Option<EventCallback>,
    ) -> Result<LlmReply> {
        // agy may emit a leading warning line before the JSON object; extract the JSON payload safely.
        let payload = serde_json::from_str::<Value>(stdout.trim())
            .ok()
            .or_else(|| {
                stdout
                    .lines()
                    .rev()
                    .find(|l| l.trim().starts_with('{'))
                    .and_then(|l| serde_json::from_str::<Value>(l.trim()).ok())
            })
            .or_else(|| extract_json_object(stdout))
            .ok_or_else(|| {
                NaveMixError::Provider(format!(
                    "Antigravity CLI returned unexpected output: {}",
                    &stdout[..stdout.len().min(280)]
                ))
            })?;

        if payload["status"].as_str() == Some("ERROR") || payload["is_error"].as_bool().unwrap_or(false) {
            let msg = payload["error"]
                .as_str()
                .or_else(|| payload["response"].as_str())
                .unwrap_or("Antigravity CLI reported an error");
            return Err(NaveMixError::Provider(msg.to_string()));
        }

        let usage = TokenUsage {
            input_tokens: payload["usage"]["input_tokens"].as_u64().unwrap_or(0),
            output_tokens: payload["usage"]["output_tokens"].as_u64().unwrap_or(0),
            cache_read_tokens: payload["usage"]["cache_read_tokens"].as_u64().unwrap_or(0),
        };

        let structured = payload
            .get("structured_output")
            .filter(|v| v.is_object())
            .cloned()
            .or_else(|| {
                payload
                    .get("response")
                    .and_then(Value::as_str)
                    .and_then(extract_json_object)
            });

        let fallback = payload
            .get("response")
            .and_then(Value::as_str)
            .unwrap_or(stdout.trim());

        Ok(envelope_to_reply(structured, fallback, usage, on_event))
    }
}

impl LlmProvider for AntigravitySubscriptionProvider {
    fn name(&self) -> &str {
        "antigravity-cli"
    }
    fn model(&self) -> &str {
        if self.model.is_empty() {
            "Antigravity default"
        } else {
            &self.model
        }
    }
    fn info(&self) -> Value {
        json!({
            "provider": "antigravity-cli",
            "model": self.model(),
            "ready": true,
            "is_demo": false,
            "mode": "subscription",
            "label": "Google Antigravity CLI",
        })
    }

    fn create<'a>(
        &'a self,
        system: &'a str,
        tools: &'a [Value],
        messages: &'a [Value],
        on_event: Option<EventCallback>,
    ) -> BoxFuture<'a, Result<LlmReply>> {
        Box::pin(async move {
            let full_prompt = format!(
                "[SYSTEM INSTRUCTIONS]\n{system}\n\n{}\n\n[CONVERSATION]\n{}\n\nRespond ONLY with the structured JSON object.",
                render_tool_contract(tools),
                render_transcript(messages)
            );
            let tmp = tempfile::Builder::new()
                .prefix("navemix_agy_")
                .tempdir()?;
            let schema_path = tmp.path().join("envelope.schema.json");
            std::fs::write(
                &schema_path,
                serde_json::to_string(&envelope_json_schema()).unwrap_or_default(),
            )?;

            let mut args = vec![
                "--output-format".into(),
                "json".into(),
                "--json-schema".into(),
                schema_path.to_string_lossy().to_string(),
                "--disable-slash-commands".into(),
                "--sandbox".into(),
                "--print-timeout".into(),
                "180s".into(),
            ];
            if !self.model.is_empty() {
                args.push("--model".into());
                args.push(self.model.clone());
            }
            args.push("-p".into());
            args.push(full_prompt);

            let cwd = tmp.path().to_path_buf();
            let (code, stdout, stderr) = run_cli_with_stdin(
                &self.binary,
                &args,
                "",
                &[
                    "GEMINI_API_KEY",
                    "GOOGLE_API_KEY",
                    "ANTHROPIC_API_KEY",
                    "OPENAI_API_KEY",
                ],
                Some(&cwd),
            )
            .await?;

            if code != 0 {
                let err = if stderr.trim().is_empty() {
                    stdout.trim()
                } else {
                    stderr.trim()
                };
                let low = err.to_ascii_lowercase();
                if ["login", "not signed in", "sign in", "unauthorized", "authenticate"]
                    .iter()
                    .any(|w| low.contains(w))
                {
                    return Err(NaveMixError::ProviderSetup(
                        "Sign in to Google Antigravity first (click 'Sign in in Browser' or run `agy login`).".into(),
                    ));
                }
                return Err(NaveMixError::Provider(format!(
                    "Antigravity CLI error: {}",
                    &err[..err.len().min(350)]
                )));
            }
            Self::parse_antigravity_output(&stdout, &on_event)
        })
    }
}

// --- Concurrent Cached Subscription Detection ---

#[derive(Debug, Clone, Serialize)]
pub struct SubscriptionStatus {
    pub installed: bool,
    pub logged_in: bool,
    pub detail: String,
}

type StatusCacheEntry = (Instant, HashMap<String, SubscriptionStatus>);

fn cache() -> &'static RwLock<Option<StatusCacheEntry>> {
    static CELL: OnceLock<RwLock<Option<StatusCacheEntry>>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(None))
}

async fn check_claude_cli() -> SubscriptionStatus {
    let Some(bin) = find_binary("claude") else {
        return SubscriptionStatus { installed: false, logged_in: false, detail: "Not installed".into() };
    };
    let out = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new(bin).args(["auth", "status"]).kill_on_drop(true).output(),
    )
    .await;
    if let Ok(Ok(res)) = out {
        let s = String::from_utf8_lossy(&res.stdout);
        if let Ok(v) = serde_json::from_str::<Value>(&s) {
            let logged_in = v["loggedIn"].as_bool().unwrap_or(false);
            let method = v["authMethod"].as_str().unwrap_or("none");
            let detail = if logged_in {
                format!("Signed in ({method})")
            } else {
                "Installed — sign in with your Claude account".into()
            };
            return SubscriptionStatus { installed: true, logged_in, detail };
        }
    }
    SubscriptionStatus { installed: true, logged_in: false, detail: "Installed — run `claude auth login`".into() }
}

async fn check_codex_cli() -> SubscriptionStatus {
    let Some(bin) = find_binary("codex") else {
        return SubscriptionStatus { installed: false, logged_in: false, detail: "Not installed".into() };
    };
    let out = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new(bin).args(["login", "status"]).kill_on_drop(true).output(),
    )
    .await;
    if let Ok(Ok(res)) = out {
        let raw_out = String::from_utf8_lossy(&res.stdout);
        let raw_err = String::from_utf8_lossy(&res.stderr);
        let text = if raw_out.trim().is_empty() { raw_err.trim() } else { raw_out.trim() };
        let logged_in = res.status.success() && text.to_ascii_lowercase().contains("logged in");
        let detail = if logged_in {
            text.to_string()
        } else {
            "Installed — sign in with your ChatGPT account".into()
        };
        return SubscriptionStatus { installed: true, logged_in, detail };
    }
    SubscriptionStatus { installed: true, logged_in: false, detail: "Installed — run `codex login`".into() }
}

async fn check_gemini_cli() -> SubscriptionStatus {
    if find_binary("gemini").is_none() {
        return SubscriptionStatus { installed: false, logged_in: false, detail: "Not installed".into() };
    }
    let dir = user_home_dir().join(".gemini");
    let has_oauth = dir.join("oauth_creds.json").exists() || dir.join("google_accounts.json").exists();
    SubscriptionStatus {
        installed: true,
        logged_in: has_oauth,
        detail: if has_oauth {
            "Signed in with Google account".into()
        } else {
            "Installed — run `gemini` once to sign in with Google".into()
        },
    }
}

async fn check_agy_cli() -> SubscriptionStatus {
    let Some(bin) = find_binary("agy") else {
        return SubscriptionStatus {
            installed: false,
            logged_in: false,
            detail: "Not installed".into(),
        };
    };
    let out = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new(bin)
            .args(["login", "--status"])
            .kill_on_drop(true)
            .output(),
    )
    .await;
    if let Ok(Ok(res)) = out {
        let raw_out = String::from_utf8_lossy(&res.stdout);
        let raw_err = String::from_utf8_lossy(&res.stderr);
        let text = if raw_out.trim().is_empty() {
            raw_err.trim()
        } else {
            raw_out.trim()
        };
        let logged_in = res.status.success();
        let detail = if logged_in {
            if text.is_empty() {
                "Signed in with Google Antigravity".into()
            } else {
                text.lines().next().unwrap_or(text).trim().to_string()
            }
        } else {
            "Installed — click Sign in in Browser (`agy login`)".into()
        };
        return SubscriptionStatus {
            installed: true,
            logged_in,
            detail,
        };
    }
    SubscriptionStatus {
        installed: true,
        logged_in: false,
        detail: "Installed — run `agy login`".into(),
    }
}

pub async fn detect_subscriptions(refresh: bool) -> HashMap<String, SubscriptionStatus> {
    if !refresh {
        let guard = cache().read().await;
        if let Some((ts, map)) = guard.as_ref()
            && ts.elapsed() < STATUS_CACHE_TTL
        {
            return map.clone();
        }
    }

    let (cl, cx, agy, gm) = tokio::join!(
        check_claude_cli(),
        check_codex_cli(),
        check_agy_cli(),
        check_gemini_cli()
    );
    let mut map = HashMap::new();
    map.insert("claude-subscription".into(), cl);
    map.insert("chatgpt-subscription".into(), cx);
    map.insert("antigravity-cli".into(), agy);
    map.insert("google-subscription".into(), gm);

    let mut guard = cache().write().await;
    *guard = Some((Instant::now(), map.clone()));
    map
}

pub async fn invalidate_subscription_cache() {
    let mut guard = cache().write().await;
    *guard = None;
}

pub fn launch_subscription_login(provider_id: &str) -> Result<Value> {
    match provider_id {
        "claude-subscription" => {
            let bin = find_binary("claude").ok_or_else(|| {
                NaveMixError::ProviderSetup("Install Claude Code first: curl -fsSL https://claude.ai/install.sh | bash".into())
            })?;
            let _ = std::process::Command::new(bin)
                .args(["auth", "login"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            Ok(json!({
                "started": true,
                "message": "Opened Claude sign-in in your browser. NaveMix will detect your login automatically once you finish.",
                "command": "claude auth login"
            }))
        }
        "chatgpt-subscription" => {
            let bin = find_binary("codex").ok_or_else(|| {
                NaveMixError::ProviderSetup("Install OpenAI Codex first: npm install -g @openai/codex".into())
            })?;
            let _ = std::process::Command::new(bin)
                .arg("login")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            Ok(json!({
                "started": true,
                "message": "Opened ChatGPT sign-in in your browser. NaveMix will detect your login automatically once you finish.",
                "command": "codex login"
            }))
        }
        "antigravity-cli" => {
            let bin = find_binary("agy").ok_or_else(|| {
                NaveMixError::ProviderSetup("Install Google Antigravity CLI first: https://antigravity.google".into())
            })?;
            let _ = std::process::Command::new(bin)
                .arg("login")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            Ok(json!({
                "started": true,
                "message": "Opened Google Antigravity sign-in in your browser. NaveMix will detect your login automatically once you finish.",
                "command": "agy login"
            }))
        }
        "google-subscription" => {
            if find_binary("gemini").is_none() {
                return Err(NaveMixError::ProviderSetup(
                    "Install Gemini CLI first: npm install -g @google/gemini-cli".into(),
                ));
            }
            Ok(json!({
                "started": false,
                "message": "Gemini CLI signs in interactively: open Terminal, run `gemini`, choose 'Login with Google', then click Refresh.",
                "command": "gemini"
            }))
        }
        other => Err(NaveMixError::ProviderSetup(format!(
            "'{other}' uses an API key instead of browser CLI sign-in."
        ))),
    }
}

pub async fn launch_subscription_logout(provider_id: &str) -> Result<Value> {
    let (bin_name, args): (&str, &[&str]) = match provider_id {
        "claude-subscription" => ("claude", &["auth", "logout"]),
        "chatgpt-subscription" => ("codex", &["logout"]),
        "antigravity-cli" => ("agy", &["logout"]),
        other => {
            return Err(NaveMixError::ProviderSetup(format!(
                "Sign-out is not supported directly for '{other}'."
            )));
        }
    };
    let bin = find_binary(bin_name).ok_or_else(|| {
        NaveMixError::ProviderSetup(format!("CLI '{bin_name}' is not installed."))
    })?;
    let res = tokio::time::timeout(
        Duration::from_secs(8),
        Command::new(bin).args(args).kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| NaveMixError::Provider(format!("Timed out signing out of {bin_name}.")))?
    .map_err(|e| NaveMixError::Provider(format!("Failed to sign out of {bin_name}: {e}")))?;

    invalidate_subscription_cache().await;
    if res.status.success() {
        Ok(json!({ "ok": true, "message": format!("Signed out of {provider_id}.") }))
    } else {
        let err = String::from_utf8_lossy(&res.stderr).trim().to_string();
        Err(NaveMixError::Provider(if err.is_empty() {
            format!("Sign-out returned exit status {}", res.status)
        } else {
            err
        }))
    }
}

pub async fn test_provider_connection(provider: &dyn LlmProvider) -> Result<Value> {
    let t0 = Instant::now();
    let reply = provider
        .create(
            "You are NaveMix. Reply with a 3-word confirmation that you are ready for Sunday sound.",
            &[],
            &[json!({ "role": "user", "content": "Say hello in 3 words." })],
            None,
        )
        .await?;
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let text: String = reply
        .content
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let clean = text.trim();
    Ok(json!({
        "ok": true,
        "provider": provider.name(),
        "model": provider.model(),
        "elapsed_ms": elapsed_ms,
        "reply": if clean.is_empty() { "Ready!" } else { &clean[..clean.len().min(160)] },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_instructions_match_the_current_phase() {
        for name in ["brief_crew", "hand_back", "propose_changes"] {
            let contract = render_tool_contract(&[json!({"name":name,"input_schema":{"type":"object"}})]);
            assert!(contract.contains(&format!("Allowed tool_name values: {name} (or null)")));
            assert_eq!(contract.contains("propose_changes"), name == "propose_changes");
            assert!(contract.contains("thinking null"));
        }
    }
}
