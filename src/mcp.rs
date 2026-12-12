//! Model Context Protocol (MCP) JSON-RPC 2.0 stdio server for Claude Desktop, Cursor, and Codex.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::app::NaveMixApp;
use crate::audio_input::{AddAudioSourceRequest, UpdateAudioSourceRequest};
use crate::error::Result;

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

pub fn mcp_tools_list() -> Vec<Value> {
    vec![
        json!({
            "name": "session_state",
            "description": "Read the full NaveMix mixer state, tracks, setlist, diagnostics, room memory, and active AI provider.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "session_notes",
            "description": "Read a plain-English summary of the live rig, channels, EQ problems, diagnostics, and church Room Memory.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "chat",
            "description": "Send a natural-language request to NaveMix's Sound Tech AI (produces a reviewable Change Slip when changes are needed).",
            "inputSchema": {
                "type": "object",
                "required": ["message"],
                "properties": { "message": { "type": "string" } }
            }
        }),
        json!({
            "name": "propose_changes",
            "description": "Create a reviewable Change Slip of strongly-typed actions without applying them immediately.",
            "inputSchema": {
                "type": "object",
                "required": ["actions"],
                "properties": {
                    "actions": { "type": "array", "items": { "type": "object" } },
                    "say": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "apply_proposal",
            "description": "Apply a pending Change Slip by proposal ID to the live audio rig.",
            "inputSchema": {
                "type": "object",
                "required": ["proposal_id"],
                "properties": { "proposal_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "dismiss_proposal",
            "description": "Dismiss a pending Change Slip by proposal ID without applying it.",
            "inputSchema": {
                "type": "object",
                "required": ["proposal_id"],
                "properties": { "proposal_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "expert_mode",
            "description": "Run NaveMix Expert Mode (Auto-Fix Whole Mix) with lane-isolated specialists and automatic before/after snapshots.",
            "inputSchema": {
                "type": "object",
                "properties": { "goal": { "type": "string" } }
            }
        }),
        json!({
            "name": "direct_command",
            "description": "Send a direct live console control command (set_volume, set_mute, set_solo, set_monitoring, set_output, set_eq_band, play, stop, undo, fire_scene, transpose_song, etc.).",
            "inputSchema": {
                "type": "object",
                "required": ["cmd"],
                "properties": {
                    "cmd": { "type": "string" },
                    "args": { "type": "object" }
                }
            }
        }),
        json!({
            "name": "song_mix",
            "description": "Switch per-song mixes or save/restore/delete mix checkpoints.",
            "inputSchema": {
                "type": "object",
                "required": ["op"],
                "properties": {
                    "op": { "type": "string", "enum": ["pick", "checkpoint", "restore", "delete"] },
                    "song": { "type": "string" },
                    "label": { "type": "string" },
                    "checkpoint_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "room_memory",
            "description": "Read, add, or remove persistent sanctuary Room Memory facts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "add": { "type": "array", "items": { "type": "string" } },
                    "remove": { "type": "array", "items": { "type": "integer" } }
                }
            }
        }),
        json!({
            "name": "browse_folders",
            "description": "Browse allowed audio folders on disk ($HOME, /Volumes) for worship stems.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } }
            }
        }),
        json!({
            "name": "import_folder",
            "description": "Scan a folder of worship stems (loudness, BPM, key, vendor .als, part plan) and optionally propose an import Change Slip.",
            "inputSchema": {
                "type": "object",
                "required": ["folder"],
                "properties": {
                    "folder": { "type": "string" },
                    "note": { "type": "string" },
                    "report_only": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "ai_accounts",
            "description": "Check Claude, ChatGPT, and Google subscription CLI sign-in status, API keys, and active AI provider.",
            "inputSchema": {
                "type": "object",
                "properties": { "refresh": { "type": "boolean" } }
            }
        }),
        json!({
            "name": "list_devices",
            "description": "List available stock audio effects and presets on the connected rig.",
            "inputSchema": {
                "type": "object",
                "properties": { "device": { "type": "string" } }
            }
        }),
        json!({
            "name": "audio_inputs",
            "description": "Discover local mics, USB audio interfaces, digital mixer USB feeds, virtual/loopback devices, inspect live levels/spectrum/ringing, or add/update/remove/route any number of live audio input sources.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": ["status", "rescan", "enable_local_mic", "add_source", "update_source", "remove_source", "create_track"]
                    },
                    "source_id": { "type": "string" },
                    "label": { "type": "string" },
                    "device_name": { "type": "string" },
                    "device_id": { "type": "string" },
                    "channel_mode": { "type": "string", "enum": ["all", "mono", "stereo"] },
                    "channel": { "type": "integer" },
                    "gain_db": { "type": "number" },
                    "enabled": { "type": "boolean" },
                    "muted": { "type": "boolean" },
                    "route_to_track": { "type": "string" }
                }
            }
        }),
    ]
}

pub enum McpTarget {
    Local(Arc<NaveMixApp>),
    Remote { base_url: String, client: reqwest::Client },
}

impl McpTarget {
    pub fn remote(url: &str) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()?;
        Ok(Self::Remote {
            base_url: url.trim_end_matches('/').to_string(),
            client,
        })
    }

    async fn call_tool(&self, name: &str, args: &Value) -> std::result::Result<Value, String> {
        match self {
            Self::Local(app) => Self::call_local(app, name, args).await,
            Self::Remote { base_url, client } => {
                Self::call_remote(base_url, client, name, args).await
            }
        }
    }

    async fn call_local(
        app: &Arc<NaveMixApp>,
        name: &str,
        args: &Value,
    ) -> std::result::Result<Value, String> {
        match name {
            "session_state" => Ok(app.state_payload()),
            "session_notes" => Ok(json!({ "notes": app.session_notes() })),
            "chat" => {
                let msg = args["message"].as_str().unwrap_or("");
                app.chat(msg, None).await.map_err(|e| e.to_string())?;
                Ok(app.state_payload())
            }
            "propose_changes" => {
                let acts = args["actions"].as_array().cloned().unwrap_or_default();
                let say = args["say"].as_str();
                let prop = app
                    .create_manual_proposal(&acts, say)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "proposal": prop }))
            }
            "apply_proposal" => {
                let pid = args["proposal_id"].as_str().unwrap_or("");
                let prop = app.apply_proposal(pid).await.map_err(|e| e.to_string())?;
                Ok(json!({ "proposal": prop, "state": app.state_payload() }))
            }
            "dismiss_proposal" => {
                let pid = args["proposal_id"].as_str().unwrap_or("");
                let prop = app.dismiss_proposal(pid).map_err(|e| e.to_string())?;
                Ok(json!({ "proposal": prop }))
            }
            "expert_mode" => {
                let goal = args["goal"].as_str().unwrap_or("");
                let res = app.run_expert(goal).await.map_err(|e| e.to_string())?;
                Ok(json!({ "expert": res, "state": app.state_payload() }))
            }
            "direct_command" => {
                let cmd = args["cmd"].as_str().unwrap_or("");
                let cargs = args.get("args").cloned().unwrap_or_else(|| json!({}));
                let res = app
                    .direct_command(cmd, &cargs)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "result": res }))
            }
            "song_mix" => {
                let op = args["op"].as_str().unwrap_or("pick");
                app.handle_song_mix_op(
                    op,
                    args["song"].as_str(),
                    args["label"].as_str(),
                    args["checkpoint_id"].as_str(),
                )
                .map_err(|e| e.to_string())?;
                Ok(app.state_payload())
            }
            "room_memory" => {
                let add: Vec<String> = args["add"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                let remove: Vec<u32> = args["remove"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_u64().map(|n| n as u32)).collect())
                    .unwrap_or_default();
                if !add.is_empty() {
                    app.room.add(&add);
                }
                if !remove.is_empty() {
                    app.room.remove(&remove);
                }
                Ok(json!({ "facts": app.room.facts() }))
            }
            "browse_folders" => app
                .browse_folders(args["path"].as_str())
                .map_err(|e| e.to_string()),
            "import_folder" => {
                let folder = args["folder"].as_str().unwrap_or("");
                let note = args["note"].as_str().unwrap_or("");
                let report_only = args["report_only"].as_bool().unwrap_or(false);
                app.import_folder(folder, note, report_only)
                    .await
                    .map_err(|e| e.to_string())
            }
            "ai_accounts" => {
                let refresh = args["refresh"].as_bool().unwrap_or(false);
                Ok(app.ai_accounts_payload(refresh).await)
            }
            "list_devices" => {
                if let Some(dev) = args["device"].as_str().filter(|s| !s.is_empty()) {
                    let presets = app.backend().list_presets(dev).map_err(|e| e.to_string())?;
                    Ok(json!({ "device": dev, "presets": presets }))
                } else {
                    Ok(json!({ "devices": app.snapshot().stock_devices }))
                }
            }
            "audio_inputs" => {
                let op = args["op"].as_str().unwrap_or("status");
                match op {
                    "rescan" => {
                        let _ = app.audio_inputs.rescan_devices();
                        Ok(app.audio_inputs.status_payload())
                    }
                    "enable_local_mic" => {
                        let route = args["route_to_track"].as_str().map(str::to_string);
                        let src = app
                            .audio_inputs
                            .enable_local_mic(route)
                            .map_err(|e| e.to_string())?;
                        app.sync_audio_source_to_board(&src);
                        Ok(app.audio_inputs.status_payload())
                    }
                    "add_source" => {
                        let req: AddAudioSourceRequest =
                            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
                        let src = app.audio_inputs.add_source(req).map_err(|e| e.to_string())?;
                        app.sync_audio_source_to_board(&src);
                        Ok(json!({ "source": src, "audio": app.audio_inputs.status_payload() }))
                    }
                    "update_source" => {
                        let sid = args["source_id"].as_str().unwrap_or("");
                        let patch: UpdateAudioSourceRequest =
                            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
                        let src = app
                            .audio_inputs
                            .update_source(sid, patch)
                            .map_err(|e| e.to_string())?;
                        app.sync_audio_source_to_board(&src);
                        Ok(json!({ "source": src, "audio": app.audio_inputs.status_payload() }))
                    }
                    "remove_source" => {
                        let sid = args["source_id"].as_str().unwrap_or("");
                        app.audio_inputs
                            .remove_source(sid)
                            .map_err(|e| e.to_string())?;
                        Ok(app.audio_inputs.status_payload())
                    }
                    "create_track" => {
                        let sid = args["source_id"].as_str().unwrap_or("");
                        app.create_track_from_audio_source(sid)
                            .map_err(|e| e.to_string())
                    }
                    _ => Ok(app.audio_inputs.status_payload()),
                }
            }
            other => Err(format!("Unknown MCP tool '{other}'.")),
        }
    }

    async fn call_remote(
        base_url: &str,
        client: &reqwest::Client,
        name: &str,
        args: &Value,
    ) -> std::result::Result<Value, String> {
        let req = match name {
            "session_state" => client.get(format!("{base_url}/api/state")),
            "session_notes" => client.get(format!("{base_url}/api/notes")),
            "chat" => client.post(format!("{base_url}/api/chat")).json(args),
            "propose_changes" => client.post(format!("{base_url}/api/proposals")).json(args),
            "apply_proposal" => {
                let pid = args["proposal_id"].as_str().unwrap_or("");
                client.post(format!("{base_url}/api/proposals/{pid}/apply")).json(&json!({}))
            }
            "dismiss_proposal" => {
                let pid = args["proposal_id"].as_str().unwrap_or("");
                client.post(format!("{base_url}/api/proposals/{pid}/dismiss")).json(&json!({}))
            }
            "expert_mode" => client.post(format!("{base_url}/api/expert")).json(args),
            "direct_command" => client.post(format!("{base_url}/api/live")).json(args),
            "song_mix" => client.post(format!("{base_url}/api/song-mix")).json(args),
            "room_memory" => client.post(format!("{base_url}/api/room")).json(args),
            "browse_folders" => {
                let url = match args["path"].as_str() {
                    Some(p) => format!("{base_url}/api/folders?path={}", urlencoding(p)),
                    None => format!("{base_url}/api/folders"),
                };
                client.get(url)
            }
            "import_folder" => client.post(format!("{base_url}/api/import")).json(args),
            "ai_accounts" => {
                let r = if args["refresh"].as_bool().unwrap_or(false) { "?refresh=1" } else { "" };
                client.get(format!("{base_url}/api/ai/accounts{r}"))
            }
            "list_devices" => {
                if let Some(d) = args["device"].as_str().filter(|s| !s.is_empty()) {
                    client.get(format!("{base_url}/api/presets?device={}", urlencoding(d)))
                } else {
                    client.get(format!("{base_url}/api/devices"))
                }
            }
            "audio_inputs" => {
                let op = args["op"].as_str().unwrap_or("status");
                let sid = args["source_id"].as_str().unwrap_or("");
                match op {
                    "rescan" => client.post(format!("{base_url}/api/audio/rescan")).json(&json!({})),
                    "enable_local_mic" => client.post(format!("{base_url}/api/audio/sources/quick-mic")).json(args),
                    "add_source" => client.post(format!("{base_url}/api/audio/sources")).json(args),
                    "update_source" => client.post(format!("{base_url}/api/audio/sources/{sid}")).json(args),
                    "remove_source" => client.post(format!("{base_url}/api/audio/sources/{sid}/delete")).json(&json!({})),
                    "create_track" => client.post(format!("{base_url}/api/audio/sources/{sid}/create-track")).json(&json!({})),
                    _ => client.get(format!("{base_url}/api/audio/status")),
                }
            }
            other => return Err(format!("Unknown MCP tool '{other}'.")),
        };

        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .unwrap_or_else(|_| json!({ "error": format!("HTTP {status}") }));
        if !status.is_success() {
            return Err(body["error"]
                .as_str()
                .unwrap_or("Remote server error")
                .to_string());
        }
        Ok(body)
    }
}

fn urlencoding(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Handle a single JSON-RPC 2.0 request value and return an optional response (notifications return None).
pub async fn handle_rpc_request(target: &McpTarget, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req["method"].as_str().unwrap_or("");

    // Notifications have no id
    if method.starts_with("notifications/") || id.is_none() {
        return None;
    }
    let id = id.unwrap_or(Value::Null);

    match method {
        "initialize" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "navemix",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }
        })),
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": mcp_tools_list() }
        })),
        "tools/call" => {
            let params = &req["params"];
            let name = params["name"].as_str().unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match target.call_tool(name, &args).await {
                Ok(data) => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": serde_json::to_string_pretty(&data).unwrap_or_default()
                        }]
                    }
                })),
                Err(err_msg) => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "isError": true,
                        "content": [{ "type": "text", "text": err_msg }]
                    }
                })),
            }
        }
        other => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {other}")
            }
        })),
    }
}

pub async fn run_mcp_stdio(target: McpTarget) -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => handle_rpc_request(&target, &req).await,
            Err(e) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32700,
                    "message": format!("Parse error: {e}")
                }
            })),
        };
        if let Some(reply) = resp {
            let mut bytes = serde_json::to_vec(&reply)?;
            bytes.push(b'\n');
            stdout.write_all(&bytes).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}
