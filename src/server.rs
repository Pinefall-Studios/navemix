//! Axum HTTP/SSE server, live LAN PIN middleware, Console/MIDI/Network/AI settings routes, and static React SPA serving.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Path as AxumPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::{self, Stream};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::{BroadcastStream, IntervalStream};
use tower_http::services::{ServeDir, ServeFile};

use crate::app::NaveMixApp;
use crate::audio_input::{
    AddAudioSourceRequest, BrowserAudioFrame, UpdateAudioSourceRequest,
};
use crate::backends::discovery::local_lan_ips;
use crate::error::{NaveMixError, Result};
use crate::midi::MidiLearnRequest;
use crate::models::FolderKey;
use crate::storage::{ConsoleSettings, MidiMapping};

#[derive(Clone)]
pub struct ServerState {
    pub app: Arc<NaveMixApp>,
    pub lan_pin: Arc<RwLock<Option<String>>>,
    pub bind_host: String,
    pub bind_port: u16,
}

fn is_loopback(ip: IpAddr) -> bool {
    ip.is_loopback()
}

async fn lan_pin_middleware(
    State(state): State<ServerState>,
    req: Request,
    next: Next,
) -> Response {
    let required_pin = state
        .lan_pin
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    if let Some(ref pin) = required_pin
        && !pin.is_empty()
        && req.uri().path().starts_with("/api/")
    {
        let remote_is_local = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| is_loopback(ci.0.ip()))
            .unwrap_or(false);

        if !remote_is_local {
            let hdr_ok = req
                .headers()
                .get("x-navemix-pin")
                .or_else(|| req.headers().get("x-holysound-pin"))
                .and_then(|v| v.to_str().ok())
                .map(|v| v == pin)
                .unwrap_or(false);
            let query_ok = req
                .uri()
                .query()
                .map(|q| q.split('&').any(|pair| pair == format!("pin={pin}")))
                .unwrap_or(false);
            if !hdr_ok && !query_ok {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": "LAN PIN required (pass X-NaveMix-Pin header)." })),
                )
                    .into_response();
            }
        }
    }
    next.run(req).await
}

fn err_response(err: NaveMixError) -> Response {
    let status = err.http_status();
    (status, Json(json!({ "error": err.to_string() }))).into_response()
}

// --- Core Session & Chat Handlers ---

async fn get_state(State(s): State<ServerState>) -> Response {
    // A desk that's powered down can take a full socket timeout to poll.
    match tokio::task::spawn_blocking(move || s.app.state_payload()).await {
        Ok(state) => Json(state).into_response(),
        Err(err) => err_response(NaveMixError::Internal(err.to_string())),
    }
}

async fn get_notes(State(s): State<ServerState>) -> impl IntoResponse {
    Json(json!({ "notes": s.app.session_notes() }))
}

async fn get_devices(State(s): State<ServerState>) -> impl IntoResponse {
    let snap = s.app.snapshot();
    Json(json!({ "devices": snap.stock_devices }))
}

#[derive(Deserialize)]
struct PresetsQuery {
    device: Option<String>,
}

async fn get_presets(State(s): State<ServerState>, Query(q): Query<PresetsQuery>) -> Response {
    let dev = q.device.unwrap_or_default();
    match s.app.backend().list_presets(&dev) {
        Ok(presets) => Json(json!({ "device": dev, "presets": presets })).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct AuditQuery {
    limit: Option<usize>,
}

async fn get_audit(State(s): State<ServerState>, Query(q): Query<AuditQuery>) -> impl IntoResponse {
    let limit = q.limit.unwrap_or(50).min(500);
    Json(json!({ "entries": s.app.audit.recent(limit) }))
}

#[derive(Deserialize)]
struct ChatBody {
    message: String,
}

async fn post_chat(State(s): State<ServerState>, Json(body): Json<ChatBody>) -> Response {
    match s.app.chat(&body.message, None).await {
        Ok(_) => Json(s.app.state_payload()).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct CreateProposalBody {
    actions: Vec<Value>,
    say: Option<String>,
}

async fn post_create_proposal(
    State(s): State<ServerState>,
    Json(body): Json<CreateProposalBody>,
) -> Response {
    match s.app.create_manual_proposal(&body.actions, body.say.as_deref()) {
        Ok(prop) => Json(json!({ "proposal": prop, "state": s.app.state_payload() })).into_response(),
        Err(e) => err_response(e),
    }
}

async fn post_apply_proposal(
    State(s): State<ServerState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match s.app.apply_proposal(&id).await {
        Ok(_) => Json(s.app.state_payload()).into_response(),
        Err(e) => err_response(e),
    }
}

async fn post_dismiss_proposal(
    State(s): State<ServerState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match s.app.dismiss_proposal(&id) {
        Ok(_) => Json(s.app.state_payload()).into_response(),
        Err(e) => err_response(e),
    }
}

async fn get_export_proposal(
    State(s): State<ServerState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match s.app.export_proposal_als(&id) {
        Ok((filename, bytes)) => {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            if let Ok(val) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
                headers.insert(header::CONTENT_DISPOSITION, val);
            }
            (StatusCode::OK, headers, Body::from(bytes)).into_response()
        }
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct ExpertBody {
    #[serde(default)]
    goal: String,
}

async fn post_expert(State(s): State<ServerState>, Json(body): Json<ExpertBody>) -> Response {
    match s.app.run_expert(&body.goal).await {
        Ok(outcome) => {
            let mut state = s.app.state_payload();
            if let Some(obj) = state.as_object_mut() {
                obj.insert(
                    "expert".into(),
                    json!({
                        "ok": outcome.ok,
                        "applied": outcome.applied,
                        "rounds": outcome.rounds,
                        "summary": outcome.summary,
                    }),
                );
            }
            Json(state).into_response()
        }
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct LiveCmdBody {
    cmd: String,
    #[serde(default)]
    args: Value,
}

async fn post_live(State(s): State<ServerState>, Json(body): Json<LiveCmdBody>) -> Response {
    let app = Arc::clone(&s.app);
    let cmd = body.cmd;
    let args = body.args;
    // A moving fader only needs acknowledgement. Publish the full board on release.
    let preview = cmd == "set_volume" && args["preview"] == true;
    let res = tokio::task::spawn_blocking(move || app.direct_command(&cmd, &args)).await;
    match res {
        Ok(Ok(result)) if preview => Json(json!({ "result": result })).into_response(),
        Ok(Ok(result)) => {
            s.app.conversation.feed().emit("sync", json!({ "source": "ui" }));
            Json(json!({ "result": result, "state": s.app.state_payload() })).into_response()
        }
        Ok(Err(e)) => err_response(e),
        Err(e) => err_response(NaveMixError::Internal(e.to_string())),
    }
}

#[derive(Deserialize)]
struct SongMixBody {
    op: String,
    song: Option<String>,
    label: Option<String>,
    checkpoint_id: Option<String>,
}

async fn post_song_mix(State(s): State<ServerState>, Json(body): Json<SongMixBody>) -> Response {
    match s.app.handle_song_mix_op(
        &body.op,
        body.song.as_deref(),
        body.label.as_deref(),
        body.checkpoint_id.as_deref(),
    ) {
        Ok(()) => Json(s.app.state_payload()).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct RoomBody {
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<u32>,
}

async fn post_room(State(s): State<ServerState>, Json(body): Json<RoomBody>) -> impl IntoResponse {
    if !body.add.is_empty() {
        s.app.room.add(&body.add);
    }
    if !body.remove.is_empty() {
        s.app.room.remove(&body.remove);
    }
    Json(s.app.state_payload())
}

#[derive(Deserialize)]
struct TrackFolderBody {
    track: String,
    folder: String,
}

async fn post_track_folder(
    State(s): State<ServerState>,
    Json(body): Json<TrackFolderBody>,
) -> Response {
    let Some(fk) = FolderKey::parse_str(&body.folder) else {
        return err_response(NaveMixError::Validation(format!(
            "Unknown folder '{}'.",
            body.folder
        )));
    };
    s.app.folders.move_track(&body.track, Some(fk));
    Json(s.app.state_payload()).into_response()
}

#[derive(Deserialize)]
struct TrackKeyBody {
    track: String,
    follows: bool,
}

async fn post_track_key(
    State(s): State<ServerState>,
    Json(body): Json<TrackKeyBody>,
) -> impl IntoResponse {
    s.app.folders.set_follows_key(&body.track, body.follows);
    Json(s.app.state_payload())
}

#[derive(Deserialize)]
struct FoldersQuery {
    path: Option<String>,
}

async fn get_folders(State(s): State<ServerState>, Query(q): Query<FoldersQuery>) -> Response {
    match s.app.browse_folders(q.path.as_deref()) {
        Ok(listing) => Json(listing).into_response(),
        Err(e) => err_response(e),
    }
}

#[derive(Deserialize)]
struct ImportBody {
    folder: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    report_only: bool,
}

async fn post_import(State(s): State<ServerState>, Json(body): Json<ImportBody>) -> Response {
    match s
        .app
        .import_folder(&body.folder, &body.note, body.report_only)
        .await
    {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => err_response(e),
    }
}

async fn post_reset(State(s): State<ServerState>) -> Response {
    let _operation = match s.app.conversation.begin_operation() {
        Ok(guard) => guard,
        Err(err) => return err_response(err),
    };
    s.app.conversation.reset();
    Json(s.app.state_payload()).into_response()
}

// --- AI Accounts & Subscriptions ---

#[derive(Deserialize)]
struct AccountsQuery {
    refresh: Option<String>,
}

async fn get_ai_accounts(
    State(s): State<ServerState>,
    Query(q): Query<AccountsQuery>,
) -> impl IntoResponse {
    let refresh = matches!(q.refresh.as_deref(), Some("1") | Some("true") | Some("yes"));
    Json(s.app.ai_accounts_payload(refresh).await)
}

#[derive(Deserialize)]
struct AIConfigBody {
    provider: Option<String>,
    model: Option<String>,
    api_keys: Option<HashMap<String, Option<String>>>,
    gloo_tradition: Option<String>,
}

async fn post_ai_config(
    State(s): State<ServerState>,
    Json(body): Json<AIConfigBody>,
) -> impl IntoResponse {
    Json(
        s.app
            .update_ai_config(body.provider, body.model, body.api_keys, body.gloo_tradition)
            .await,
    )
}

#[derive(Deserialize)]
struct AIProviderBody {
    provider: String,
}

async fn post_ai_login(State(s): State<ServerState>, Json(body): Json<AIProviderBody>) -> Response {
    match s.app.launch_ai_login(&body.provider) {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => err_response(e),
    }
}

async fn post_ai_logout(
    State(s): State<ServerState>,
    Json(body): Json<AIProviderBody>,
) -> Response {
    match s.app.launch_ai_logout(&body.provider).await {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => err_response(e),
    }
}

async fn post_ai_test(State(s): State<ServerState>) -> Response {
    match s.app.test_ai_connection().await {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => err_response(e),
    }
}

// --- Sound Console Configuration & Network Discovery ---

async fn get_console_config(State(s): State<ServerState>) -> impl IntoResponse {
    Json(s.app.console_config_payload())
}

async fn finish_setup(State(s): State<ServerState>) -> Response {
    match std::fs::write(s.app.home_dir.join("setup-complete"), b"1") {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(err) => err_response(err.into()),
    }
}

#[derive(Deserialize)]
struct ConsoleConfigBody {
    #[serde(flatten)]
    config: ConsoleSettings,
    #[serde(default)]
    require_connection: bool,
    #[serde(default)]
    from_practice: bool,
}

async fn post_console_config(
    State(s): State<ServerState>,
    Json(body): Json<ConsoleConfigBody>,
) -> Response {
    let result = tokio::task::spawn_blocking(move || {
        let _operation = s.app.conversation.begin_operation()?;
        if body.from_practice && (s.app.backend().name() != "simulated" || s.app.snapshot().is_playing) {
            return Err(NaveMixError::Conflict("The mixer is in use. Select a desk manually.".into()));
        }
        s.app.update_console_config(body.config, body.require_connection)
    }).await;
    match result {
        Ok(Ok(payload)) => Json(payload).into_response(),
        Ok(Err(err)) => err_response(err),
        Err(err) => err_response(NaveMixError::Internal(err.to_string())),
    }
}

#[derive(Deserialize)]
struct ConsoleTestBody {
    backend: String,
    #[serde(default = "default_localhost")]
    host: String,
    #[serde(default)]
    port: u16,
}

fn default_localhost() -> String {
    "127.0.0.1".into()
}

async fn post_console_test(
    State(s): State<ServerState>,
    Json(body): Json<ConsoleTestBody>,
) -> Response {
    match s
        .app
        .test_console_connection(body.backend, body.host, body.port)
        .await
    {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => err_response(e),
    }
}

async fn post_console_scan(State(s): State<ServerState>) -> Response {
    match s.app.scan_network_consoles().await {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => err_response(e),
    }
}

// --- Native MIDI Bridge & Learn ---

async fn get_midi_status(State(s): State<ServerState>) -> impl IntoResponse {
    Json(s.app.midi.status_payload())
}

// Missing fields leave a port alone. Explicit JSON null must actually disconnect it.
fn midi_port_patch<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<Option<String>>, D::Error> {
    Option::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct MidiConfigBody {
    #[serde(default)]
    only_if_unset: bool,
    #[serde(default, deserialize_with = "midi_port_patch")]
    input_port: Option<Option<String>>,
    #[serde(default, deserialize_with = "midi_port_patch")]
    output_port: Option<Option<String>>,
    profile: Option<String>,
    mirror_output: Option<bool>,
    mappings: Option<Vec<MidiMapping>>,
    #[serde(default)]
    reset_profile_mappings: bool,
}

async fn post_midi_config(
    State(s): State<ServerState>,
    Json(body): Json<MidiConfigBody>,
) -> Response {
    let result = tokio::task::spawn_blocking(move || {
        let midi_status = if body.only_if_unset {
            let input = body.input_port.flatten()
                .ok_or_else(|| NaveMixError::Validation("Choose a MIDI input.".into()))?;
            s.app.midi.connect_first_input(input)?
        } else {
            s.app.midi.update_config(
                body.input_port,
                body.output_port,
                body.profile,
                body.mirror_output,
                body.mappings,
                body.reset_profile_mappings,
            )?
        };
        Ok(json!({ "midi": midi_status, "state": s.app.state_payload() }))
    }).await;
    match result {
        Ok(Ok(payload)) => Json(payload).into_response(),
        Ok(Err(err)) => err_response(err),
        Err(err) => err_response(NaveMixError::Internal(err.to_string())),
    }
}

#[derive(Deserialize)]
struct MidiLearnBody {
    #[serde(default)]
    cancel: bool,
    #[serde(flatten)]
    request: Option<MidiLearnRequest>,
}

async fn post_midi_learn(
    State(s): State<ServerState>,
    Json(body): Json<MidiLearnBody>,
) -> Response {
    if body.cancel {
        s.app.midi.cancel_learn();
        return Json(s.app.midi.status_payload()).into_response();
    }
    let Some(req) = body.request else {
        return err_response(NaveMixError::Validation(
            "Provide action & label to start MIDI Learn, or cancel: true.".into(),
        ));
    };
    s.app.midi.start_learn(req);
    Json(s.app.midi.status_payload()).into_response()
}

async fn post_midi_test(State(s): State<ServerState>) -> Response {
    match s.app.midi.send_test_pulse() {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => err_response(e),
    }
}

// --- Native Multi-Source Audio Inputs & Browser Mic Ingest ---

async fn get_audio_status(State(s): State<ServerState>) -> impl IntoResponse {
    Json(s.app.audio_inputs.status_payload())
}

async fn post_audio_rescan(State(s): State<ServerState>) -> Response {
    let app = Arc::clone(&s.app);
    match tokio::task::spawn_blocking(move || {
        let _ = app.audio_inputs.rescan_devices();
        json!({
            "audio": app.audio_inputs.status_payload(),
            "state": app.state_payload(),
        })
    })
    .await
    {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => err_response(NaveMixError::Internal(e.to_string())),
    }
}

async fn post_audio_add_source(
    State(s): State<ServerState>,
    Json(body): Json<AddAudioSourceRequest>,
) -> Response {
    let app = Arc::clone(&s.app);
    let res = tokio::task::spawn_blocking(move || {
        let src = app.audio_inputs.add_source(body)?;
        app.sync_audio_source_to_board(&src);
        app.conversation
            .feed()
            .emit("sync", json!({ "source": "audio_input" }));
        Ok::<Value, NaveMixError>(json!({
            "source": src,
            "audio": app.audio_inputs.status_payload(),
            "state": app.state_payload(),
        }))
    })
    .await;
    match res {
        Ok(Ok(payload)) => Json(payload).into_response(),
        Ok(Err(e)) => err_response(e),
        Err(e) => err_response(NaveMixError::Internal(e.to_string())),
    }
}

#[derive(Deserialize, Default)]
struct QuickMicBody {
    #[serde(default)]
    route_to_track: Option<String>,
}

async fn post_audio_quick_mic(
    State(s): State<ServerState>,
    body: Option<Json<QuickMicBody>>,
) -> Response {
    let app = Arc::clone(&s.app);
    let route = body.and_then(|b| b.0.route_to_track);
    let res = tokio::task::spawn_blocking(move || {
        let src = app.audio_inputs.enable_local_mic(route)?;
        app.sync_audio_source_to_board(&src);
        app.conversation
            .feed()
            .emit("sync", json!({ "source": "audio_input" }));
        Ok::<Value, NaveMixError>(json!({
            "source": src,
            "audio": app.audio_inputs.status_payload(),
            "state": app.state_payload(),
        }))
    })
    .await;
    match res {
        Ok(Ok(payload)) => Json(payload).into_response(),
        Ok(Err(e)) => err_response(e),
        Err(e) => err_response(NaveMixError::Internal(e.to_string())),
    }
}

async fn post_audio_update_source(
    State(s): State<ServerState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<UpdateAudioSourceRequest>,
) -> Response {
    let app = Arc::clone(&s.app);
    let res = tokio::task::spawn_blocking(move || {
        let src = app.audio_inputs.update_source(&id, body)?;
        app.sync_audio_source_to_board(&src);
        app.conversation
            .feed()
            .emit("sync", json!({ "source": "audio_input" }));
        Ok::<Value, NaveMixError>(json!({
            "source": src,
            "audio": app.audio_inputs.status_payload(),
            "state": app.state_payload(),
        }))
    })
    .await;
    match res {
        Ok(Ok(payload)) => Json(payload).into_response(),
        Ok(Err(e)) => err_response(e),
        Err(e) => err_response(NaveMixError::Internal(e.to_string())),
    }
}

async fn post_audio_delete_source(
    State(s): State<ServerState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let app = Arc::clone(&s.app);
    let res = tokio::task::spawn_blocking(move || {
        app.audio_inputs.remove_source(&id)?;
        app.conversation
            .feed()
            .emit("sync", json!({ "source": "audio_input" }));
        Ok::<Value, NaveMixError>(json!({
            "audio": app.audio_inputs.status_payload(),
            "state": app.state_payload(),
        }))
    })
    .await;
    match res {
        Ok(Ok(payload)) => Json(payload).into_response(),
        Ok(Err(e)) => err_response(e),
        Err(e) => err_response(NaveMixError::Internal(e.to_string())),
    }
}

async fn post_audio_create_track(
    State(s): State<ServerState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let app = Arc::clone(&s.app);
    let res = tokio::task::spawn_blocking(move || app.create_track_from_audio_source(&id)).await;
    match res {
        Ok(Ok(payload)) => Json(payload).into_response(),
        Ok(Err(e)) => err_response(e),
        Err(e) => err_response(NaveMixError::Internal(e.to_string())),
    }
}

#[derive(Deserialize)]
struct BrowserIngestBody {
    frames: Vec<BrowserAudioFrame>,
}

async fn post_audio_browser_ingest(
    State(s): State<ServerState>,
    Json(body): Json<BrowserIngestBody>,
) -> impl IntoResponse {
    let updated = s.app.audio_inputs.ingest_browser_telemetry(body.frames);
    Json(json!({ "ok": true, "updated": updated }))
}

#[derive(Deserialize)]
struct AudioMonitorSettingsBody {
    monitor_enabled: Option<bool>,
    monitor_output_device: Option<Option<String>>,
    monitor_volume_db: Option<f64>,
}

async fn post_audio_settings(
    State(s): State<ServerState>,
    Json(body): Json<AudioMonitorSettingsBody>,
) -> Response {
    let app = Arc::clone(&s.app);
    let res = tokio::task::spawn_blocking(move || {
        let _ = app.audio_inputs.update_monitor_settings(
            body.monitor_enabled,
            body.monitor_output_device,
            body.monitor_volume_db,
        );
        json!({
            "audio": app.audio_inputs.status_payload(),
            "state": app.state_payload(),
        })
    })
    .await;
    match res {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => err_response(NaveMixError::Internal(e.to_string())),
    }
}

// --- Church Wi-Fi / Network Remote Access ---

fn build_network_info(s: &ServerState) -> Value {
    let lan_ips = local_lan_ips();
    let lan_exposed = s.bind_host == "0.0.0.0" || s.bind_host == "::";
    let lan_urls: Vec<String> = lan_ips
        .iter()
        .map(|ip| format!("http://{ip}:{}", s.bind_port))
        .collect();
    let active_pin = s.lan_pin.read().unwrap_or_else(|e| e.into_inner()).clone();
    let saved = s.app.network_settings.get();
    let display_pin = active_pin
        .clone()
        .or_else(|| (!saved.pin.is_empty()).then_some(saved.pin))
        .unwrap_or_default();

    json!({
        "bind_host": s.bind_host,
        "port": s.bind_port,
        "lan_exposed": lan_exposed,
        "local_url": format!("http://127.0.0.1:{}", s.bind_port),
        "lan_ips": lan_ips,
        "lan_urls": lan_urls,
        "pin_enabled": active_pin.is_some(),
        "pin": display_pin,
        "lan_command": format!("navemix serve --lan --port {}", s.bind_port),
    })
}

async fn get_network_info(State(s): State<ServerState>) -> impl IntoResponse {
    Json(build_network_info(&s))
}

#[derive(Deserialize)]
struct NetworkConfigBody {
    pin_enabled: Option<bool>,
    pin: Option<String>,
    #[serde(default)]
    regenerate_pin: bool,
}

async fn post_network_config(
    State(s): State<ServerState>,
    Json(body): Json<NetworkConfigBody>,
) -> impl IntoResponse {
    let mut new_pin = body.pin.clone();
    if body.regenerate_pin {
        let code = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(4821)
            % 9000)
            + 1000;
        new_pin = Some(format!("{code:04}"));
    }

    let saved = s.app.network_settings.update(body.pin_enabled, new_pin);
    let effective = if saved.pin_enabled && !saved.pin.is_empty() {
        Some(saved.pin.clone())
    } else if saved.pin_enabled {
        let code = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_millis())
            .unwrap_or(2026)
            % 9000)
            + 1000;
        let generated_pin = format!("{code:04}");
        let _ = s.app.network_settings.update(Some(true), Some(generated_pin.clone()));
        Some(generated_pin)
    } else {
        None
    };

    *s.lan_pin.write().unwrap_or_else(|e| e.into_inner()) = effective;
    Json(build_network_info(&s))
}

// --- Server-Sent Events (AI Stream + MIDI/Sync + 10 Hz Live Meters) ---

async fn sse_events(
    State(s): State<ServerState>,
) -> Sse<impl Stream<Item = std::result::Result<Event, Infallible>>> {
    let rx = s.app.conversation.feed().subscribe();
    let ready = stream::once(async {
        Ok::<Event, Infallible>(
            Event::default().data(json!({ "type": "ready", "data": {} }).to_string()),
        )
    });
    let live = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(val) => Some(Ok(Event::default().data(val.to_string()))),
        Err(_) => None,
    });
    Sse::new(ready.chain(live)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

async fn sse_meters(
    State(s): State<ServerState>,
) -> Sse<impl Stream<Item = std::result::Result<Event, Infallible>>> {
    let app = Arc::clone(&s.app);
    let interval = tokio::time::interval(Duration::from_millis(100));
    let stream = IntervalStream::new(interval).map(move |_| {
        let frame = app.live_meters();
        let data = serde_json::to_string(&frame).unwrap_or_else(|_| "{\"fresh\":false}".into());
        Ok::<Event, Infallible>(Event::default().data(data))
    });
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

/// Shared HTTP API. The CLI serves files from disk, while the desktop app embeds them.
pub fn create_api_router(
    app: Arc<NaveMixApp>,
    lan_pin: Option<String>,
    bind_host: String,
    bind_port: u16,
) -> Router {
    let saved_net = app.network_settings.get();
    let initial_pin = lan_pin.or_else(|| {
        (saved_net.pin_enabled && !saved_net.pin.is_empty()).then_some(saved_net.pin)
    });

    let state = ServerState {
        app,
        lan_pin: Arc::new(RwLock::new(initial_pin)),
        bind_host,
        bind_port,
    };

    Router::new()
        .route("/api/state", get(get_state))
        .route("/api/notes", get(get_notes))
        .route("/api/devices", get(get_devices))
        .route("/api/presets", get(get_presets))
        .route("/api/audit", get(get_audit))
        .route("/api/chat", post(post_chat))
        .route("/api/proposals", post(post_create_proposal))
        .route("/api/proposals/{id}/apply", post(post_apply_proposal))
        .route("/api/proposals/{id}/dismiss", post(post_dismiss_proposal))
        .route("/api/proposals/{id}/export", get(get_export_proposal))
        .route("/api/expert", post(post_expert))
        .route("/api/live", post(post_live))
        .route("/api/song-mix", post(post_song_mix))
        .route("/api/room", post(post_room))
        .route("/api/track-folder", post(post_track_folder))
        .route("/api/track-key", post(post_track_key))
        .route("/api/folders", get(get_folders))
        .route("/api/import", post(post_import))
        .route("/api/reset", post(post_reset))
        // AI accounts
        .route("/api/ai/accounts", get(get_ai_accounts))
        .route("/api/ai/config", post(post_ai_config))
        .route("/api/ai/login", post(post_ai_login))
        .route("/api/ai/logout", post(post_ai_logout))
        .route("/api/ai/test", post(post_ai_test))
        // Console hardware & discovery
        .route("/api/setup/finish", post(finish_setup))
        .route("/api/console/config", get(get_console_config).post(post_console_config))
        .route("/api/console/test", post(post_console_test))
        .route("/api/console/scan", post(post_console_scan))
        // MIDI hardware & learn
        .route("/api/midi/status", get(get_midi_status))
        .route("/api/midi/config", post(post_midi_config))
        .route("/api/midi/learn", post(post_midi_learn))
        .route("/api/midi/test", post(post_midi_test))
        // Multi-source live audio inputs (local mic, USB interfaces, virtual/Dante, browser)
        .route("/api/audio/status", get(get_audio_status))
        .route("/api/audio/rescan", post(post_audio_rescan))
        .route("/api/audio/sources", post(post_audio_add_source))
        .route("/api/audio/sources/quick-mic", post(post_audio_quick_mic))
        .route("/api/audio/sources/{id}", post(post_audio_update_source))
        .route("/api/audio/sources/{id}/delete", post(post_audio_delete_source))
        .route("/api/audio/sources/{id}/create-track", post(post_audio_create_track))
        .route("/api/audio/browser-ingest", post(post_audio_browser_ingest))
        .route("/api/audio/settings", post(post_audio_settings))
        // Church Wi-Fi & remote access
        .route("/api/network/info", get(get_network_info))
        .route("/api/network/config", post(post_network_config))
        // SSE
        .route("/api/events", get(sse_events))
        .route("/api/meters", get(sse_meters))
        .layer(middleware::from_fn_with_state(state.clone(), lan_pin_middleware))
        .with_state(state)
}

pub fn create_router_with_bind(
    app: Arc<NaveMixApp>,
    lan_pin: Option<String>,
    web_dist: Option<PathBuf>,
    bind_host: String,
    bind_port: u16,
) -> Router {
    let api = create_api_router(app, lan_pin, bind_host, bind_port);
    if let Some(dist_dir) = web_dist
        && dist_dir.join("index.html").exists()
    {
        let index = dist_dir.join("index.html");
        api.fallback_service(ServeDir::new(dist_dir).not_found_service(ServeFile::new(index)))
    } else {
        api.route(
            "/",
            get(|| async {
                (
                    StatusCode::OK,
                    [("content-type", "text/html; charset=utf-8")],
                    "<html><head><title>NaveMix</title></head><body style='background:#0d1015;color:#f1f4f8;font-family:system-ui;padding:32px'>\
                     <h1>NaveMix is running</h1>\
                     <p>Build the web UI via <code>cd web &amp;&amp; npm install &amp;&amp; npm run build</code>, or query <code>/api/state</code>.</p>\
                     </body></html>",
                )
            }),
        )
    }
}

pub fn create_router(
    app: Arc<NaveMixApp>,
    lan_pin: Option<String>,
    web_dist: Option<PathBuf>,
) -> Router {
    create_router_with_bind(app, lan_pin, web_dist, "127.0.0.1".into(), 8765)
}

pub fn default_web_dist() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("web/dist"),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("web/dist")))
            .unwrap_or_default(),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("web/dist"),
    ];
    candidates.into_iter().find(|p| p.join("index.html").exists())
}

pub async fn serve_http(
    app: Arc<NaveMixApp>,
    host: &str,
    port: u16,
    lan_pin: Option<String>,
) -> Result<()> {
    let dist = default_web_dist();
    let router = create_router_with_bind(app, lan_pin.clone(), dist, host.to_string(), port);
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .map_err(|e| NaveMixError::Validation(format!("Invalid bind address {host}:{port}: {e}")))?;

    let listener = TcpListener::bind(addr).await?;
    println!("NaveMix listening on http://{addr}");
    if host == "0.0.0.0" {
        for ip in local_lan_ips() {
            println!("  Church Wi-Fi / iPad URL: http://{ip}:{port}");
        }
    }
    if let Some(ref pin) = lan_pin {
        println!("  LAN PIN protection enabled (PIN: {pin})");
    }

    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
        println!("\nShutting down NaveMix cleanly…");
    })
    .await?;

    Ok(())
}
