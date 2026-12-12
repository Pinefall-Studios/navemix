//! Direct HTTPS streaming LLM providers (Anthropic, OpenAI, Gemini, OpenRouter, Gloo) + built-in Demo AI.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::StreamExt;
use regex::Regex;
use reqwest::Client;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::ai::{BoxFuture, EventCallback, LlmProvider, LlmReply, TokenUsage};
use crate::error::{NaveMixError, Result};

fn build_http_client() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(180))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| NaveMixError::Provider(format!("Failed to initialize HTTP client: {e}")))
}

fn to_openai_tools(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t["name"],
                    "description": t.get("description").cloned().unwrap_or_else(|| json!("")),
                    "parameters": t.get("input_schema").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                }
            })
        })
        .collect()
}

fn to_openai_messages(system: &str, messages: &[Value]) -> Vec<Value> {
    let mut out = vec![json!({ "role": "system", "content": system })];
    for msg in messages {
        let role = msg["role"].as_str().unwrap_or("user");
        let content = &msg["content"];
        if let Some(s) = content.as_str() {
            out.push(json!({ "role": role, "content": s }));
            continue;
        }
        let Some(blocks) = content.as_array() else { continue };
        if role == "user" {
            let mut texts = Vec::new();
            for b in blocks {
                match b["type"].as_str().unwrap_or("") {
                    "tool_result" => {
                        let pref = if b["is_error"].as_bool().unwrap_or(false) { "Error: " } else { "" };
                        let body = b["content"].as_str().unwrap_or("").to_string();
                        out.push(json!({
                            "role": "tool",
                            "tool_call_id": b["tool_use_id"],
                            "content": format!("{pref}{body}"),
                        }));
                    }
                    "text" => {
                        if let Some(t) = b["text"].as_str() {
                            texts.push(t.to_string());
                        }
                    }
                    _ => {}
                }
            }
            if !texts.is_empty() {
                out.push(json!({ "role": "user", "content": texts.join("\n") }));
            }
        } else if role == "assistant" {
            let mut texts = Vec::new();
            let mut tcalls = Vec::new();
            for b in blocks {
                match b["type"].as_str().unwrap_or("") {
                    "text" => {
                        if let Some(t) = b["text"].as_str().filter(|s| !s.is_empty()) {
                            texts.push(t.to_string());
                        }
                    }
                    "tool_use" => {
                        tcalls.push(json!({
                            "id": b["id"],
                            "type": "function",
                            "function": {
                                "name": b["name"],
                                "arguments": serde_json::to_string(&b["input"]).unwrap_or_else(|_| "{}".into()),
                            }
                        }));
                    }
                    _ => {}
                }
            }
            let mut entry = serde_json::Map::new();
            entry.insert("role".into(), json!("assistant"));
            entry.insert(
                "content".into(),
                if texts.is_empty() { Value::Null } else { json!(texts.join("\n")) },
            );
            if !tcalls.is_empty() {
                entry.insert("tool_calls".into(), json!(tcalls));
            }
            out.push(Value::Object(entry));
        }
    }
    out
}

pub struct AnthropicProvider {
    api_key: String,
    model: String,
    base_url: String,
    client: Client,
}

impl AnthropicProvider {
    pub fn new(api_key: String, model: String, base_url: String) -> Result<Self> {
        if api_key.trim().is_empty() {
            return Err(NaveMixError::ProviderSetup("ANTHROPIC_API_KEY is not set.".into()));
        }
        Ok(Self {
            api_key,
            model,
            base_url: base_url.trim_end_matches('/').to_string(),
            client: build_http_client()?,
        })
    }
}

impl LlmProvider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn info(&self) -> Value {
        json!({
            "provider": "anthropic",
            "model": self.model,
            "ready": true,
            "is_demo": false,
            "mode": "api",
            "label": "Anthropic API",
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
            let mut payload = json!({
                "model": self.model,
                "max_tokens": 8192,
                "system": [{ "type": "text", "text": system, "cache_control": { "type": "ephemeral" } }],
                "messages": messages,
                "stream": true,
            });
            if !tools.is_empty() {
                payload["tools"] = json!(tools);
                payload["tool_choice"] = json!({ "type": "auto", "disable_parallel_tool_use": true });
            }

            let resp = self
                .client
                .post(format!("{}/v1/messages", self.base_url))
                .header("x-api-key", &self.api_key)
                .header("anthropic-version", "2023-06-01")
                .header("content-type", "application/json")
                .json(&payload)
                .send()
                .await
                .map_err(|e| NaveMixError::Provider(format!("Couldn't reach Anthropic: {e}")))?;

            let status = resp.status().as_u16();
            if status == 401 || status == 403 {
                return Err(NaveMixError::ProviderSetup(
                    "Your Anthropic API key was rejected. Check ANTHROPIC_API_KEY.".into(),
                ));
            }
            if status == 429 {
                return Err(NaveMixError::Provider("Anthropic is rate-limiting requests. Try again shortly.".into()));
            }
            if status >= 400 {
                let body = resp.text().await.unwrap_or_default();
                return Err(NaveMixError::Provider(format!(
                    "Anthropic returned HTTP {status}: {}",
                    &body[..body.len().min(300)]
                )));
            }

            let mut blocks: Vec<Value> = Vec::new();
            let mut cur_block: Option<Value> = None;
            let mut json_buf = String::new();
            let mut stop_reason = "end_turn".to_string();
            let mut usage = TokenUsage::default();
            let mut line_buf = String::new();

            let mut stream = resp.bytes_stream();
            while let Some(chunk_res) = stream.next().await {
                let chunk = chunk_res.map_err(|e| NaveMixError::Provider(format!("Stream interrupted: {e}")))?;
                line_buf.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(pos) = line_buf.find('\n') {
                    let line = line_buf[..pos].trim().to_string();
                    line_buf.drain(..=pos);
                    let Some(raw) = line.strip_prefix("data:").map(str::trim) else { continue };
                    if raw.is_empty() || raw == "[DONE]" {
                        continue;
                    }
                    let Ok(ev) = serde_json::from_str::<Value>(raw) else { continue };
                    match ev["type"].as_str().unwrap_or("") {
                        "message_start" => {
                            let u = &ev["message"]["usage"];
                            usage.input_tokens += u["input_tokens"].as_u64().unwrap_or(0);
                            usage.cache_read_tokens += u["cache_read_input_tokens"].as_u64().unwrap_or(0);
                        }
                        "content_block_start" => {
                            let cb = &ev["content_block"];
                            json_buf.clear();
                            match cb["type"].as_str().unwrap_or("") {
                                "text" => cur_block = Some(json!({ "type": "text", "text": cb["text"].as_str().unwrap_or("") })),
                                "thinking" => cur_block = Some(json!({ "type": "thinking", "thinking": cb["thinking"].as_str().unwrap_or("") })),
                                "tool_use" => {
                                    let tname = cb["name"].as_str().unwrap_or("").to_string();
                                    if let Some(ref sink) = on_event {
                                        sink("tool", json!(tname));
                                    }
                                    cur_block = Some(json!({
                                        "type": "tool_use",
                                        "id": cb["id"].as_str().unwrap_or("tool"),
                                        "name": tname,
                                        "input": {},
                                    }));
                                }
                                _ => cur_block = None,
                            }
                        }
                        "content_block_delta" => {
                            if let Some(ref mut cb) = cur_block {
                                let d = &ev["delta"];
                                match d["type"].as_str().unwrap_or("") {
                                    "text_delta" => {
                                        let piece = d["text"].as_str().unwrap_or("");
                                        if let Some(t) = cb["text"].as_str() {
                                            cb["text"] = json!(format!("{t}{piece}"));
                                        }
                                        if !piece.is_empty() && let Some(ref sink) = on_event {
                                            sink("text", json!(piece));
                                        }
                                    }
                                    "thinking_delta" => {
                                        let piece = d["thinking"].as_str().unwrap_or("");
                                        if let Some(t) = cb["thinking"].as_str() {
                                            cb["thinking"] = json!(format!("{t}{piece}"));
                                        }
                                        if !piece.is_empty() && let Some(ref sink) = on_event {
                                            sink("thinking", json!(piece));
                                        }
                                    }
                                    "input_json_delta" => {
                                        json_buf.push_str(d["partial_json"].as_str().unwrap_or(""));
                                    }
                                    _ => {}
                                }
                            }
                        }
                        "content_block_stop" => {
                            if let Some(mut cb) = cur_block.take() {
                                if cb["type"] == "tool_use" {
                                    cb["input"] = if json_buf.trim().is_empty() {
                                        json!({})
                                    } else {
                                        serde_json::from_str(&json_buf).unwrap_or_else(|_| json!({ "__raw__": json_buf }))
                                    };
                                }
                                blocks.push(cb);
                            }
                            json_buf.clear();
                        }
                        "message_delta" => {
                            if let Some(sr) = ev["delta"]["stop_reason"].as_str() {
                                stop_reason = sr.to_string();
                            }
                            usage.output_tokens += ev["usage"]["output_tokens"].as_u64().unwrap_or(0);
                        }
                        _ => {}
                    }
                }
            }

            Ok(LlmReply { stop_reason, content: blocks, usage })
        })
    }
}

pub struct OpenAICompatProvider {
    provider_name: String,
    api_key: String,
    model: String,
    base_url: String,
    extra_headers: Vec<(String, String)>,
    extra_body: Option<Value>,
    send_parallel_flag: bool,
    client: Client,
}

impl OpenAICompatProvider {
    pub fn new(
        provider_name: &str,
        api_key: String,
        model: String,
        base_url: String,
        extra_headers: Vec<(String, String)>,
        extra_body: Option<Value>,
        send_parallel_flag: bool,
    ) -> Result<Self> {
        if api_key.trim().is_empty() {
            return Err(NaveMixError::ProviderSetup(format!(
                "API key for {provider_name} is not set."
            )));
        }
        Ok(Self {
            provider_name: provider_name.to_string(),
            api_key,
            model,
            base_url: base_url.trim_end_matches('/').to_string(),
            extra_headers,
            extra_body,
            send_parallel_flag,
            client: build_http_client()?,
        })
    }
}

impl LlmProvider for OpenAICompatProvider {
    fn name(&self) -> &str {
        &self.provider_name
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn info(&self) -> Value {
        let label = match self.provider_name.as_str() {
            "openai" => "OpenAI API",
            "gemini" => "Google Gemini API",
            "openrouter" => "OpenRouter",
            "gloo" => "Gloo AI Studio",
            other => other,
        };
        json!({
            "provider": self.provider_name,
            "model": self.model,
            "ready": true,
            "is_demo": false,
            "mode": "api",
            "label": label,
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
            let mut body = serde_json::Map::new();
            body.insert("model".into(), json!(self.model));
            body.insert("messages".into(), json!(to_openai_messages(system, messages)));
            body.insert("stream".into(), json!(true));
            if !tools.is_empty() {
                body.insert("tools".into(), json!(to_openai_tools(tools)));
                if self.send_parallel_flag {
                    body.insert("parallel_tool_calls".into(), json!(false));
                }
            }
            if let Some(Value::Object(extra)) = &self.extra_body {
                for (k, v) in extra {
                    body.insert(k.clone(), v.clone());
                }
            }

            let url = if self.base_url.ends_with("/chat/completions") {
                self.base_url.clone()
            } else {
                format!("{}/chat/completions", self.base_url)
            };

            let mut req = self
                .client
                .post(&url)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Content-Type", "application/json");
            for (k, v) in &self.extra_headers {
                req = req.header(k, v);
            }

            let resp = req
                .json(&Value::Object(body))
                .send()
                .await
                .map_err(|e| NaveMixError::Provider(format!("Couldn't reach {}: {e}", self.provider_name)))?;

            let status = resp.status().as_u16();
            if status == 401 || status == 403 {
                return Err(NaveMixError::ProviderSetup(format!(
                    "Your {} API key was rejected.",
                    self.provider_name
                )));
            }
            if status == 429 {
                return Err(NaveMixError::Provider(format!(
                    "{} is busy right now. Try again shortly.",
                    self.provider_name
                )));
            }
            if status >= 400 {
                let err_body = resp.text().await.unwrap_or_default();
                return Err(NaveMixError::Provider(format!(
                    "{} returned HTTP {status}: {}",
                    self.provider_name,
                    &err_body[..err_body.len().min(300)]
                )));
            }

            let ctype = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();

            let mut text_acc = String::new();
            let mut think_acc = String::new();
            let mut tool_calls: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
            let mut finish_reason = "stop".to_string();
            let mut usage = TokenUsage::default();

            if !ctype.contains("text/event-stream") {
                let data: Value = resp
                    .json()
                    .await
                    .map_err(|e| NaveMixError::Provider(format!("Invalid JSON response: {e}")))?;
                let choice = &data["choices"][0];
                if let Some(fr) = choice["finish_reason"].as_str() {
                    finish_reason = fr.to_string();
                }
                if let Some(t) = choice["message"]["content"].as_str() {
                    text_acc.push_str(t);
                    if let Some(ref sink) = on_event {
                        sink("text", json!(t));
                    }
                }
                if let Some(tcs) = choice["message"]["tool_calls"].as_array() {
                    for (i, tc) in tcs.iter().enumerate() {
                        let id = tc["id"].as_str().unwrap_or("call").to_string();
                        let name = tc["function"]["name"].as_str().unwrap_or("").to_string();
                        let args = tc["function"]["arguments"].as_str().unwrap_or("{}").to_string();
                        if !name.is_empty() && let Some(ref sink) = on_event {
                            sink("tool", json!(name));
                        }
                        tool_calls.insert(i, (id, name, args));
                    }
                }
                usage.input_tokens = data["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
                usage.output_tokens = data["usage"]["completion_tokens"].as_u64().unwrap_or(0);
            } else {
                let mut line_buf = String::new();
                let mut stream = resp.bytes_stream();
                while let Some(chunk_res) = stream.next().await {
                    let chunk = chunk_res.map_err(|e| NaveMixError::Provider(format!("Stream error: {e}")))?;
                    line_buf.push_str(&String::from_utf8_lossy(&chunk));
                    while let Some(pos) = line_buf.find('\n') {
                        let line = line_buf[..pos].trim().to_string();
                        line_buf.drain(..=pos);
                        let Some(raw) = line.strip_prefix("data:").map(str::trim) else { continue };
                        if raw.is_empty() || raw == "[DONE]" {
                            continue;
                        }
                        let Ok(ev) = serde_json::from_str::<Value>(raw) else { continue };
                        if let Some(u) = ev.get("usage").and_then(Value::as_object) {
                            usage.input_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(usage.input_tokens);
                            usage.output_tokens = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(usage.output_tokens);
                        }
                        let choice = &ev["choices"][0];
                        if let Some(fr) = choice["finish_reason"].as_str() {
                            finish_reason = fr.to_string();
                        }
                        let delta = &choice["delta"];
                        if let Some(rc) = delta["reasoning_content"].as_str() {
                            think_acc.push_str(rc);
                            if let Some(ref sink) = on_event {
                                sink("thinking", json!(rc));
                            }
                        }
                        if let Some(txt) = delta["content"].as_str() {
                            text_acc.push_str(txt);
                            if let Some(ref sink) = on_event {
                                sink("text", json!(txt));
                            }
                        }
                        if let Some(tcs) = delta["tool_calls"].as_array() {
                            for tc in tcs {
                                let idx = tc["index"].as_u64().unwrap_or(0) as usize;
                                let entry = tool_calls.entry(idx).or_insert_with(|| {
                                    (format!("call_{}", &Uuid::new_v4().simple().to_string()[..8]), String::new(), String::new())
                                });
                                if let Some(id) = tc["id"].as_str() {
                                    entry.0 = id.to_string();
                                }
                                if let Some(n) = tc["function"]["name"].as_str() {
                                    entry.1.push_str(n);
                                    if let Some(ref sink) = on_event {
                                        sink("tool", json!(entry.1));
                                    }
                                }
                                if let Some(a) = tc["function"]["arguments"].as_str() {
                                    entry.2.push_str(a);
                                }
                            }
                        }
                    }
                }
            }

            let mut blocks = Vec::new();
            if !think_acc.is_empty() {
                blocks.push(json!({ "type": "thinking", "thinking": think_acc }));
            }
            if !text_acc.is_empty() {
                blocks.push(json!({ "type": "text", "text": text_acc }));
            }
            for (_i, (id, name, args)) in tool_calls {
                let parsed: Value = serde_json::from_str(&args).unwrap_or_else(|_| json!({ "__raw__": args }));
                blocks.push(json!({ "type": "tool_use", "id": id, "name": name, "input": parsed }));
            }

            let has_tool = blocks.iter().any(|b| b["type"] == "tool_use");
            let stop_reason = if has_tool {
                "tool_use"
            } else {
                match finish_reason.as_str() {
                    "length" => "max_tokens",
                    "content_filter" => "refusal",
                    _ => "end_turn",
                }
            }
            .to_string();

            Ok(LlmReply { stop_reason, content: blocks, usage })
        })
    }
}

/// Built-in deterministic local Sound Tech AI — zero API key, zero network, instant demos & offline practice.
pub struct DemoRuleProvider;

impl DemoRuleProvider {
    fn extract_last_user(messages: &[Value]) -> String {
        for msg in messages.iter().rev() {
            if msg["role"].as_str() == Some("user") {
                if let Some(s) = msg["content"].as_str() {
                    return s.to_string();
                }
                if let Some(arr) = msg["content"].as_array() {
                    let texts: Vec<&str> = arr
                        .iter()
                        .filter(|b| b["type"] == "text")
                        .filter_map(|b| b["text"].as_str())
                        .collect();
                    if !texts.is_empty() {
                        return texts.join("\n");
                    }
                }
            }
        }
        String::new()
    }

    fn ended_with_tool_result(messages: &[Value]) -> bool {
        let Some(last) = messages.last() else { return false };
        if last["role"] != "user" {
            return false;
        }
        let Some(arr) = last["content"].as_array() else { return false };
        let has_tr = arr.iter().any(|b| b["type"] == "tool_result");
        let has_say = arr
            .iter()
            .any(|b| b["type"] == "text" && b["text"].as_str().unwrap_or("").contains("The volunteer says:"));
        has_tr && !has_say
    }

    fn emit(
        text: &str,
        thinking: &str,
        tool: Option<(&str, Value)>,
        on_event: &Option<EventCallback>,
    ) -> LlmReply {
        let mut blocks = Vec::new();
        if !thinking.is_empty() {
            if let Some(sink) = on_event {
                sink("thinking", json!(thinking));
            }
            blocks.push(json!({ "type": "thinking", "thinking": thinking }));
        }
        if !text.is_empty() {
            if let Some(sink) = on_event {
                sink("text", json!(text));
            }
            blocks.push(json!({ "type": "text", "text": text }));
        }
        if let Some((tname, tinp)) = tool {
            if let Some(sink) = on_event {
                sink("tool", json!(tname));
            }
            blocks.push(json!({
                "type": "tool_use",
                "id": format!("demo_{}", &Uuid::new_v4().simple().to_string()[..8]),
                "name": tname,
                "input": tinp,
            }));
            return LlmReply {
                stop_reason: "tool_use".into(),
                content: blocks,
                usage: TokenUsage { input_tokens: 110, output_tokens: 75, cache_read_tokens: 0 },
            };
        }
        LlmReply {
            stop_reason: "end_turn".into(),
            content: blocks,
            usage: TokenUsage { input_tokens: 80, output_tokens: 35, cache_read_tokens: 0 },
        }
    }

    fn guess_song(msg: &str, session_part: &str) -> String {
        let low = msg.to_ascii_lowercase();
        let re = Regex::new(r"(?m)^\s*\d+\.\s+([^\(\n]+)").expect("valid regex");
        let mut first: Option<String> = None;
        for cap in re.captures_iter(session_part) {
            let cand = cap[1].trim().to_string();
            if first.is_none() {
                first = Some(cand.clone());
            }
            if !cand.is_empty() && low.contains(&cand.to_ascii_lowercase()) {
                return cand;
            }
        }
        first.unwrap_or_else(|| "Way Maker".into())
    }

    fn expert_lead(prompt: &str, on_event: &Option<EventCallback>) -> LlmReply {
        let mut briefs = serde_json::Map::new();
        if prompt.contains("live_mic_silent") || (prompt.contains("Lead Vocal") && prompt.to_ascii_lowercase().contains("no low cut")) {
            briefs.insert("vocals".into(), json!("Enable live monitoring on Pastor Mic, add vocal low cut & presence, and lift Lead Vocal."));
        }
        if prompt.contains("Acoustic") && (prompt.to_ascii_lowercase().contains("harsh") || prompt.to_ascii_lowercase().contains("hollow") || prompt.contains("EQ PROBLEMS")) {
            briefs.insert("band".into(), json!("Smooth harsh/extreme EQ on Acoustic guitar."));
        }
        if prompt.contains("click_on_main") || prompt.contains("smpte_unmuted") || prompt.contains("return_too_hot") {
            briefs.insert("playback".into(), json!("Move Click/Guide off Main speakers into Band In-Ears (3/4)."));
        }
        if prompt.contains("fader_too_hot") && prompt.contains("Drums") {
            briefs.insert("rhythm".into(), json!("Restore safe headroom on Drums."));
        }

        if briefs.is_empty() {
            Self::emit(
                "Everything looks clean, balanced, and Sunday-safe.",
                "Reviewed diagnostics — zero remaining issues.",
                Some(("brief_crew", json!({ "done": true, "summary": "All channels balanced, EQ clean, and click routing safe.", "briefs": {} }))),
                on_event,
            )
        } else {
            Self::emit(
                &format!("Dispatching {} specialists to fix the mix.", briefs.len()),
                "Found routing, monitoring, level, and EQ issues across channel groups.",
                Some(("brief_crew", json!({ "done": false, "summary": "Fixing Sunday safety checks, vocal clarity, and harsh EQ.", "briefs": briefs }))),
                on_event,
            )
        }
    }

    fn expert_specialist(system: &str, prompt: &str, on_event: &Option<EventCallback>) -> LlmReply {
        let sys_low = system.to_ascii_lowercase();
        let prompt_low = prompt.to_ascii_lowercase();
        let mut actions: Vec<Value> = Vec::new();
        let mut note = "Checked my tracks — no changes needed.";

        if sys_low.contains("vocals tech") {
            if prompt.contains("Lead Vocal") {
                if prompt_low.contains("no low cut") || prompt_low.contains("eq: flat") {
                    actions.push(json!({
                        "action": "set_eq",
                        "track": "Lead Vocal",
                        "flat_first": true,
                        "bands": [
                            { "band": 1, "on": true, "type": "low cut", "freq_hz": 100.0 },
                            { "band": 3, "on": true, "type": "bell", "freq_hz": 260.0, "gain_db": -1.8, "q": 1.4 },
                            { "band": 5, "on": true, "type": "bell", "freq_hz": 3100.0, "gain_db": 2.0, "q": 1.2 }
                        ]
                    }));
                }
                if prompt.contains("-8.5 dB") || prompt.contains("-9.") || prompt.contains("-10.") {
                    actions.push(json!({ "action": "set_volume", "track": "Lead Vocal", "db": -3.5 }));
                }
            }
            if prompt.contains("live_mic_silent") && prompt.contains("Pastor Mic") {
                actions.push(json!({ "action": "set_monitoring", "track": "Pastor Mic", "mode": "in" }));
            }
            if !actions.is_empty() {
                note = "Brought Lead Vocal forward with a clean low cut and turned on Pastor Mic monitoring.";
            }
        } else if sys_low.contains("band tech") {
            if prompt.contains("Acoustic") && (prompt_low.contains("harsh") || prompt_low.contains("hollow")) {
                actions.push(json!({
                    "action": "set_eq",
                    "track": "Acoustic",
                    "flat_first": true,
                    "bands": [
                        { "band": 1, "on": true, "type": "low cut", "freq_hz": 95.0 },
                        { "band": 3, "on": true, "type": "bell", "freq_hz": 300.0, "gain_db": -2.5, "q": 1.3 },
                        { "band": 5, "on": true, "type": "bell", "freq_hz": 2800.0, "gain_db": -1.5, "q": 1.4 },
                        { "band": 7, "on": true, "type": "high shelf", "freq_hz": 9000.0, "gain_db": 1.5, "q": 0.71 }
                    ]
                }));
                note = "Replaced the extreme Acoustic EQ spikes with a smooth, natural curve.";
            }
        } else if sys_low.contains("playback tech") {
            if prompt.contains("click_on_main") && prompt.contains("Click") {
                actions.push(json!({
                    "action": "set_output",
                    "track": "Click",
                    "output": { "destination": "Ext. Out", "channel": "3/4 (Band IEM)" }
                }));
                note = "Moved Click off Main speakers and into Band In-Ears (3/4).";
            }
        } else if sys_low.contains("rhythm tech") && prompt.contains("Drums") && prompt.contains("fader_too_hot") {
            actions.push(json!({ "action": "set_volume", "track": "Drums", "db": -4.0 }));
            note = "Pulled Drums back into healthy headroom.";
        }

        Self::emit(
            note,
            "Applying safe within-lane specialist fixes.",
            Some(("hand_back", json!({ "note": note, "actions": actions }))),
            on_event,
        )
    }
}

impl LlmProvider for DemoRuleProvider {
    fn name(&self) -> &str {
        "demo"
    }
    fn model(&self) -> &str {
        "local-sound-tech-v1"
    }
    fn info(&self) -> Value {
        json!({
            "provider": "demo",
            "model": "local-sound-tech-v1",
            "ready": true,
            "is_demo": true,
            "mode": "local",
            "label": "Built-in Practice AI",
            "note": "Running built-in Practice AI — click Switch to connect your Claude, ChatGPT, or Google subscription.",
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
            let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
            let last_user = Self::extract_last_user(messages);

            if tool_names.contains(&"brief_crew") {
                return Ok(Self::expert_lead(&last_user, &on_event));
            }
            if tool_names.contains(&"hand_back") {
                return Ok(Self::expert_specialist(system, &last_user, &on_event));
            }
            if Self::ended_with_tool_result(messages) {
                return Ok(Self::emit(
                    "Done — the updated session looks good. Tell me what else you'd like to adjust for Sunday.",
                    "",
                    None,
                    &on_event,
                ));
            }

            let (session_part, user_msg) = match last_user.split_once("The volunteer says:") {
                Some((a, b)) => (a, b.trim()),
                None => (last_user.as_str(), last_user.trim()),
            };
            let low = user_msg.to_ascii_lowercase();

            // 0. Explicit Room Memory fact takes priority
            if let Some(rest) = low.strip_prefix("remember ") {
                let fact = user_msg[user_msg.len() - rest.len()..].trim();
                return Ok(Self::emit(
                    &format!("Got it — saving \"{fact}\" to your church Room Memory."),
                    "Saving church room fact.",
                    Some(("remember", json!({ "facts": [fact], "forget": [] }))),
                    &on_event,
                ));
            }

            // 1. Folder import report attached
            if last_user.contains("<song name=\"") && last_user.contains("Part tracks:") {
                let song_re = Regex::new(r#"(?s)<song name="([^"]+)">(.*?)</song>"#).expect("valid regex");
                let bpm_re = Regex::new(r"Estimated BPM:\s*([0-9.]+)").expect("valid regex");
                let part_re = Regex::new(r"(?m)^\s+-\s+([^:]+):\s+(.+)$").expect("valid regex");
                let mut actions = Vec::new();
                for cap in song_re.captures_iter(&last_user) {
                    let sname = cap[1].trim();
                    let body = &cap[2];
                    let mut add_song = json!({ "action": "add_song", "name": sname });
                    if let Some(bc) = bpm_re.captures(body)
                        && let Ok(bpm) = bc[1].parse::<f64>()
                    {
                        add_song["bpm"] = json!(bpm);
                    }
                    actions.push(add_song);
                    for pc in part_re.captures_iter(body) {
                        let part = pc[1].trim();
                        let fids: Vec<String> = pc[2]
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                        actions.push(json!({ "action": "import_part", "part": part, "files": fids, "song": sname }));
                    }
                }
                if !actions.is_empty() {
                    return Ok(Self::emit(
                        "I scanned your stems and grouped them onto your canonical church part tracks. Press Apply when ready.",
                        "Mapping stems onto shared church part tracks with safe headroom.",
                        Some(("propose_changes", json!({ "actions": actions }))),
                        &on_event,
                    ));
                }
            }

            let mut actions = Vec::new();
            let mut notes = Vec::new();

            if ((low.contains("click") || low.contains("in-ear") || low.contains("iem") || low.contains("sunday") || low.contains("check") || low.contains("problem") || low.contains("fix"))
                && session_part.to_ascii_lowercase().contains("click_on_main"))
                || (low.contains("click") && (low.contains("in-ear") || low.contains("iem") || low.contains("out of main") || low.contains("band")))
            {
                actions.push(json!({
                    "action": "set_output",
                    "track": "Click",
                    "output": { "destination": "Ext. Out", "channel": "3/4 (Band IEM)" }
                }));
                notes.push("Move Click off Main speakers and into Band In-Ears (3/4)".to_string());
            }

            if !low.starts_with("add ")
                && (low.contains("pastor") || low.contains("mic") || low.contains("silent") || low.contains("check") || low.contains("fix"))
                && session_part.to_ascii_lowercase().contains("live_mic_silent")
            {
                actions.push(json!({ "action": "set_monitoring", "track": "Pastor Mic", "mode": "in" }));
                notes.push("Turn Live On monitoring for Pastor Mic".to_string());
            }

            if (low.contains("acoustic") && ["tin", "harsh", "boxy", "eq", "fix", "mud", "warm"].iter().any(|w| low.contains(w)))
                || (["fix", "check", "problem"].iter().any(|w| low.contains(w)) && session_part.contains("Acoustic") && session_part.contains("EQ PROBLEMS"))
            {
                actions.push(json!({
                    "action": "set_eq",
                    "track": "Acoustic",
                    "flat_first": true,
                    "bands": [
                        { "band": 1, "on": true, "type": "low cut", "freq_hz": 95.0 },
                        { "band": 3, "on": true, "type": "bell", "freq_hz": 280.0, "gain_db": -2.5, "q": 1.4 },
                        { "band": 5, "on": true, "type": "bell", "freq_hz": 3200.0, "gain_db": -1.5, "q": 1.5 },
                        { "band": 7, "on": true, "type": "high shelf", "freq_hz": 8500.0, "gain_db": 1.5, "q": 0.71 }
                    ]
                }));
                notes.push("Replace harsh Acoustic EQ spikes with a gentle curve".to_string());
            }

            if (low.contains("vocal") || low.contains("singer"))
                && ["buried", "louder", "up", "bring", "more", "hear", "top"].iter().any(|w| low.contains(w))
            {
                actions.push(json!({ "action": "set_volume", "track": "Lead Vocal", "by_db": 3.5 }));
                actions.push(json!({
                    "action": "set_eq",
                    "track": "Lead Vocal",
                    "flat_first": false,
                    "bands": [
                        { "band": 1, "on": true, "type": "low cut", "freq_hz": 100.0 },
                        { "band": 5, "on": true, "type": "bell", "freq_hz": 3000.0, "gain_db": 2.0, "q": 1.2 }
                    ]
                }));
                notes.push("Lift Lead Vocal +3.5 dB with a 100 Hz low cut and gentle clarity".to_string());
            }

            let trans_re = Regex::new(r"(?i)(?:transpose|move|put|key)\s+(?:.{0,40}?\s+)?(up|down)\s+(\d+|a\s+whole\s+step|a\s+half\s+step|one|two|three)").expect("valid regex");
            if let Some(cap) = trans_re.captures(&low) {
                let dir = if cap[1].eq_ignore_ascii_case("up") { 1 } else { -1 };
                let amt = match cap[2].trim() {
                    "a whole step" | "two" => 2,
                    "a half step" | "one" => 1,
                    "three" => 3,
                    s => s.parse::<i32>().unwrap_or(2),
                };
                let song = Self::guess_song(user_msg, session_part);
                actions.push(json!({ "action": "transpose_song", "song": song, "semitones": dir * amt }));
                notes.push(format!("Transpose \"{song}\" by {:+} semitones", dir * amt));
            }

            let mute_re = Regex::new(r"(?i)\b(mute|unmute|leave out)\s+([a-z0-9 ]+?)(?:\s+in\s+([a-z0-9 ]+))?(?:[.!?]|$)").expect("valid regex");
            if actions.is_empty() && let Some(cap) = mute_re.captures(user_msg) {
                let verb = cap[1].to_ascii_lowercase();
                let track = cap[2].trim();
                let mut act = json!({ "action": "set_mute", "track": track, "on": verb != "unmute" });
                if let Some(sm) = cap.get(3) {
                    let s = sm.as_str().trim();
                    if !s.is_empty() {
                        act["song"] = json!(s);
                    }
                }
                actions.push(act);
                notes.push(format!("{} \"{track}\"", if verb == "unmute" { "Unmute" } else { "Mute" }));
            }

            if actions.is_empty() && (low.contains("reverb") || low.contains("delay")) {
                if low.contains("delay") {
                    actions.push(json!({
                        "action": "set_effect_macro",
                        "track": "B-Delay",
                        "device": "Delay",
                        "delay_sync": "dotted 1/8",
                        "feedback_pct": 35.0
                    }));
                    notes.push("Sync B-Delay to worship dotted 1/8".to_string());
                } else {
                    let delta = if ["less", "down", "dry", "wash"].iter().any(|w| low.contains(w)) { -3.0 } else { 2.5 };
                    actions.push(json!({ "action": "set_send", "track": "Lead Vocal", "to_return": "A-Reverb", "by_db": delta }));
                    notes.push(format!("Adjust Lead Vocal reverb send by {delta:+.1} dB"));
                }
            }

            let add_re = Regex::new(r"(?i)add\s+(?:a\s+|an\s+)?([a-z0-9 ]+?)(?:\s+on\s+input\s+(\d+(?:/\d+)?))?(?:[.!?]|$)").expect("valid regex");
            if actions.is_empty() && !low.contains("song") && let Some(cap) = add_re.captures(user_msg) {
                let tname = cap[1].replace("track", "").trim().to_string();
                if !tname.is_empty() {
                    let mut act = json!({
                        "action": "add_track",
                        "name": tname,
                        "devices": [{ "device": "EQ Eight" }]
                    });
                    if let Some(im) = cap.get(2) {
                        act["input"] = json!(im.as_str());
                        act["monitoring"] = json!("in");
                    }
                    actions.push(act);
                    notes.push(format!("Add track \"{tname}\""));
                }
            }

            if !actions.is_empty() {
                let summary = format!(
                    "Here's what I recommend: {}. Review the Change Slip and press Apply when ready.",
                    notes.join("; ")
                );
                return Ok(Self::emit(
                    &summary,
                    "Checked live rig diagnostics to prepare a safe Change Slip.",
                    Some(("propose_changes", json!({ "actions": actions }))),
                    &on_event,
                ));
            }

            let help = "I'm ready to help with Sunday's mix. Try asking:\n\
                        - **\"Check the set for Sunday problems\"**\n\
                        - **\"The lead vocal is getting buried\"**\n\
                        - **\"The acoustic sounds harsh and boxy\"**\n\
                        - **\"Transpose Goodness of God down 2 half steps\"**\n\
                        - Or click **Auto-Fix Whole Mix** for a full safe checkup.";
            Ok(Self::emit(help, "Offering Sunday sound tips.", None, &on_event))
        })
    }
}
