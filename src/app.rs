//! Core NaveMix application coordinator tying together hot-swappable console backends, MIDI bridge, storage, AI assistant, and Expert Mode.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::actions::{
    Executor, actions_to_rigspec, parse_and_validate_actions, run_actions,
};
use crate::ai::assistant::{Conversation, build_session_notes};
use crate::ai::expert::{ExpertOutcome, run_expert_mode};
use crate::ai::providers::DemoRuleProvider;
use crate::ai::subscriptions::{
    detect_subscriptions, launch_subscription_login, launch_subscription_logout, provider_catalog,
    test_provider_connection,
};
use crate::ai::{LlmProvider, resolve_provider};
use crate::audio::{analyze_import_folder, browse_folder};
use crate::audio_input::{AudioInputManager, dbfs_to_meter};
use crate::backends::SessionBackend;
use crate::backends::ableton::AbletonLiveBackend;
use crate::backends::allen_heath::{AllenHeathBackend, AllenHeathFamily};
use crate::backends::als_writer::render_als;
use crate::backends::discovery::{console_catalog, probe_console, scan_church_network};
use crate::backends::osc_mixer::{OscConsoleKind, X32OscBackend};
use crate::backends::simulated::SimulatedBackend;
use crate::backends::soundcraft_ui::SoundcraftUiBackend;
use crate::backends::yamaha_rcp::YamahaRcpBackend;
use crate::eq::diagnose_session;
use crate::error::{NaveMixError, Result};
use crate::midi::{MidiDispatch, MidiManager};
use crate::models::{
    EqFilterType, LiveMetersFrame, MeterReading, MonitorMode, ProposalRecord, ProposalStatus,
    SessionSnapshot, SongMixData, StepStatus, TrackKind, color_hex_map, folder_meta, round_n,
};
use crate::storage::{
    AISettingsStore, AudioInputSettingsStore, ConsoleSettings, ConsoleSettingsStore, FolderMemory,
    ImportMemory, MidiSettingsStore, NetworkSettingsStore, RoomMemory, SessionAuditLog,
    SongMixMemory, parts_directory, storage_home,
};

const TOUCH_DURATION: Duration = Duration::from_secs(12);

#[derive(Debug, Clone)]
pub struct ApplyingState {
    pub proposal_id: String,
    pub states: Vec<String>,
}

pub struct NaveMixApp {
    backend: RwLock<Arc<dyn SessionBackend>>,
    pub console_settings: Arc<ConsoleSettingsStore>,
    pub network_settings: Arc<NetworkSettingsStore>,
    pub midi_settings: Arc<MidiSettingsStore>,
    pub midi: Arc<MidiManager>,
    pub audio_input_settings: Arc<AudioInputSettingsStore>,
    pub audio_inputs: Arc<AudioInputManager>,
    pub room: Arc<RoomMemory>,
    pub folders: Arc<FolderMemory>,
    pub mixes: Arc<SongMixMemory>,
    pub imports: Arc<ImportMemory>,
    pub ai_settings: Arc<AISettingsStore>,
    pub audit: Arc<SessionAuditLog>,
    pub conversation: Arc<Conversation>,
    pub home_dir: PathBuf,
    pub parts_dir: PathBuf,
    touched: RwLock<HashMap<String, Instant>>,
    applying: RwLock<Option<ApplyingState>>,
}

pub fn build_backend_from_config(cfg: &ConsoleSettings) -> Arc<dyn SessionBackend> {
    let raw = cfg.backend.trim().to_ascii_lowercase();
    let host = if cfg.host.trim().is_empty() {
        "127.0.0.1".to_string()
    } else {
        cfg.host.trim().to_string()
    };
    let chs = if cfg.channels == 0 { 16 } else { cfg.channels };

    match raw.as_str() {
        "simulated" | "sim" => Arc::new(SimulatedBackend::with_channels(cfg.channels)),
        "ableton" => {
            let port = if cfg.port == 0 { 9877 } else { cfg.port };
            Arc::new(AbletonLiveBackend::new(host, port))
        }
        "x32" | "m32" | "osc" => {
            let port = if cfg.port == 0 { 10023 } else { cfg.port };
            Arc::new(X32OscBackend::with_kind(OscConsoleKind::X32, host, port, chs))
        }
        "xair" | "xr18" | "xr16" | "mr18" => {
            let port = if cfg.port == 0 { 10024 } else { cfg.port };
            Arc::new(X32OscBackend::with_kind(OscConsoleKind::XAir, host, port, chs))
        }
        "wing" => {
            let port = if cfg.port == 0 { 2223 } else { cfg.port };
            Arc::new(X32OscBackend::with_kind(OscConsoleKind::Wing, host, port, chs))
        }
        "osc_generic" => {
            let port = if cfg.port == 0 { 8000 } else { cfg.port };
            Arc::new(X32OscBackend::with_kind(OscConsoleKind::Generic, host, port, chs))
        }
        "yamaha" | "yamaha_rcp" | "tf" | "ql" | "cl" | "dm3" | "dm7" => {
            let port = if cfg.port == 0 { 49280 } else { cfg.port };
            Arc::new(YamahaRcpBackend::new(host, port, chs))
        }
        "ah_sq" | "sq" => {
            let port = if cfg.port == 0 { 51325 } else { cfg.port };
            Arc::new(AllenHeathBackend::new(AllenHeathFamily::Sq, host, port, chs))
        }
        "ah_qu" | "qu" => {
            let port = if cfg.port == 0 { 51325 } else { cfg.port };
            Arc::new(AllenHeathBackend::new(AllenHeathFamily::Qu, host, port, chs))
        }
        "ah_avantis" | "avantis" | "dlive" => {
            let port = if cfg.port == 0 { 51326 } else { cfg.port };
            Arc::new(AllenHeathBackend::new(AllenHeathFamily::Avantis, host, port, chs))
        }
        "soundcraft" | "soundcraft_ui" | "ui24r" => {
            let port = if cfg.port == 0 { 80 } else { cfg.port };
            Arc::new(SoundcraftUiBackend::new(host, port, chs))
        }
        _ => {
            // Auto: try Ableton Live first, fall back cleanly to SimulatedBackend
            let ab_host = crate::config_var("ABLETON_HOST").unwrap_or_else(|_| "127.0.0.1".into());
            let ab_port = crate::config_var("ABLETON_PORT")
                .ok()
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(9877);
            let live = AbletonLiveBackend::new(ab_host, ab_port);
            if live.ping() {
                Arc::new(live)
            } else {
                Arc::new(SimulatedBackend::new())
            }
        }
    }
}

pub fn build_backend(choice: Option<&str>) -> Arc<dyn SessionBackend> {
    let raw = choice
        .map(str::to_string)
        .or_else(|| crate::config_var("BACKEND").ok())
        .unwrap_or_else(|| "auto".into());
    let host = crate::config_var("MIXER_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = crate::config_var("MIXER_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let channels = crate::config_var("MIXER_CHANNELS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    build_backend_from_config(&ConsoleSettings {
        backend: raw,
        host,
        port,
        channels,
    })
}

impl NaveMixApp {
    pub async fn create(
        backend: Option<Arc<dyn SessionBackend>>,
        provider_override: Option<Arc<dyn LlmProvider>>,
        home_override: Option<&Path>,
        allow_subscription_autodetect: bool,
    ) -> Arc<Self> {
        let home_dir = storage_home(home_override);
        let parts_dir = parts_directory(home_override);

        let console_settings = Arc::new(ConsoleSettingsStore::new(home_dir.join("console_settings.json")));
        let network_settings = Arc::new(NetworkSettingsStore::new(home_dir.join("network_settings.json")));
        let midi_settings = Arc::new(MidiSettingsStore::new(home_dir.join("midi_settings.json")));
        let midi = MidiManager::new(Arc::clone(&midi_settings));
        let audio_input_settings = Arc::new(AudioInputSettingsStore::new(
            home_dir.join("audio_inputs.json"),
        ));
        let audio_inputs = AudioInputManager::new(Arc::clone(&audio_input_settings));

        let backend = backend.unwrap_or_else(|| {
            let saved = console_settings.get();
            if !saved.backend.is_empty() && saved.backend != "auto" {
                build_backend_from_config(&saved)
            } else {
                build_backend(None)
            }
        });

        let room = Arc::new(RoomMemory::new(home_dir.join("room.json")));
        let folders = Arc::new(FolderMemory::new(home_dir.join("folders.json")));
        let mixes = Arc::new(SongMixMemory::new(home_dir.join("song_mixes.json")));
        let imports = Arc::new(ImportMemory::new(home_dir.join("imports.json")));
        let ai_settings = Arc::new(AISettingsStore::new(home_dir.join("ai_settings.json")));
        let audit = Arc::new(SessionAuditLog::new(home_dir.join("sessions")));

        let (provider, init_err) = match provider_override {
            Some(p) => (p, None),
            None => {
                let env_map: HashMap<String, String> = std::env::vars().collect();
                let cfg = ai_settings.get();
                match resolve_provider(&env_map, &cfg, allow_subscription_autodetect).await {
                    Ok(p) => (p, None),
                    Err(e) => (Arc::new(DemoRuleProvider) as Arc<dyn LlmProvider>, Some(e.to_string())),
                }
            }
        };

        let conversation = Arc::new(Conversation::new(
            provider,
            Arc::clone(&room),
            Arc::clone(&mixes),
            Arc::clone(&imports),
        ));
        if let Some(err) = init_err {
            conversation.set_provider(conversation.provider(), Some(err));
        }
        conversation.set_audio_inputs(Arc::clone(&audio_inputs));

        // Seed active song mix if unset
        let snap = backend.snapshot();
        if mixes.current_song().is_none()
            && let Some(first) = snap.scenes.first()
        {
            mixes.set_current_song(Some(first.name.clone()));
            mixes.save_song_mix(&first.name, SongMixMemory::extract_from_snapshot(&snap));
        }

        let app = Arc::new(Self {
            backend: RwLock::new(backend),
            console_settings,
            network_settings,
            midi_settings,
            midi,
            audio_input_settings,
            audio_inputs,
            room,
            folders,
            mixes,
            imports,
            ai_settings,
            audit,
            conversation,
            home_dir,
            parts_dir,
            touched: RwLock::new(HashMap::new()),
            applying: RwLock::new(None),
        });

        // Wire real-time MIDI hardware dispatch -> NaveMix console + SSE broadcast
        let weak_app = Arc::downgrade(&app);
        let feed_for_midi = app.conversation.feed();
        app.midi.set_handlers(
            Arc::new(move |cmd: MidiDispatch| {
                let Some(a) = weak_app.upgrade() else { return };
                match cmd {
                    MidiDispatch::SetVolume { track_index, db } => {
                        let _ = a.direct_command("set_volume", &json!({ "track_index": track_index, "db": db }));
                    }
                    MidiDispatch::ToggleMute { track_index } => {
                        let cur = a.snapshot().tracks.get(track_index).map(|t| t.mute).unwrap_or(false);
                        let _ = a.direct_command("set_mute", &json!({ "track_index": track_index, "on": !cur }));
                    }
                    MidiDispatch::ToggleSolo { track_index } => {
                        let cur = a.snapshot().tracks.get(track_index).map(|t| t.solo).unwrap_or(false);
                        let _ = a.direct_command("set_solo", &json!({ "track_index": track_index, "on": !cur }));
                    }
                    MidiDispatch::SetPan { track_index, pan } => {
                        let _ = a.direct_command("set_pan", &json!({ "track_index": track_index, "pan": pan }));
                    }
                    MidiDispatch::FireScene { scene_index } => {
                        let _ = a.direct_command("fire_scene", &json!({ "scene_index": scene_index }));
                    }
                    MidiDispatch::NextSong => {
                        let _ = a.direct_command("next_scene", &json!({}));
                    }
                    MidiDispatch::PlayStop => {
                        let playing = a.snapshot().is_playing;
                        let _ = a.direct_command(if playing { "stop" } else { "play" }, &json!({}));
                    }
                }
                a.conversation.feed().emit("sync", json!({ "source": "midi" }));
            }),
            Arc::new(move |ev: &str, data: Value| {
                feed_for_midi.emit(ev, data);
            }),
        );
        app.midi.apply_saved_ports();
        app.midi.monitor_saved_ports();
        if allow_subscription_autodetect {
            app.audio_inputs.apply_saved_sources();
        }

        app
    }

    pub fn backend(&self) -> Arc<dyn SessionBackend> {
        Arc::clone(&self.backend.read().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn set_backend(&self, next: Arc<dyn SessionBackend>) {
        *self.backend.write().unwrap_or_else(|e| e.into_inner()) = next;
        self.conversation.invalidate_pending("The console changed.");
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        let mut s = self.backend().snapshot();
        let patched = self.audio_inputs.patched_track_readings();
        let any_solo = s.tracks.iter().any(|t| t.solo) || s.returns.iter().any(|r| r.solo);
        let mut extra_master_peak = s.master.meter.peak;
        let mut extra_master_avg = s.master.meter.average;
        let mut extra_master_clip = s.master.meter.clipping;

        for tr in &mut s.tracks {
            tr.folder = self.folders.folder_for(&tr.name);
            tr.keeps_key = self.folders.keeps_key(&tr.name);

            if let Some((src, reading)) = patched.get(&tr.name.to_ascii_lowercase()) {
                tr.is_live_input = true;
                if src.enabled && !src.muted && reading.active {
                    let audible = !tr.mute
                        && (!any_solo || tr.solo)
                        && (tr.monitoring == MonitorMode::In || tr.record_arm)
                        && tr.volume_db > -69.5;
                    if audible {
                        let post_peak_db = reading.peak_dbfs + tr.volume_db;
                        let post_rms_db = reading.rms_dbfs + tr.volume_db;
                        let pk = round_n(dbfs_to_meter(post_peak_db), 3);
                        let av = round_n(dbfs_to_meter(post_rms_db), 3);
                        let cl = reading.clipping || post_peak_db >= -0.3;
                        tr.meter = MeterReading {
                            peak: pk,
                            average: av,
                            clipping: cl,
                        };
                        if tr.output.route_type == "Master" {
                            let m_pk = round_n(dbfs_to_meter(post_peak_db + s.master.volume_db), 3);
                            let m_av = round_n(dbfs_to_meter(post_rms_db + s.master.volume_db), 3);
                            extra_master_peak = extra_master_peak.max(m_pk);
                            extra_master_avg = extra_master_avg.max(m_av);
                            extra_master_clip = extra_master_clip || cl || (post_peak_db + s.master.volume_db >= -0.3);
                        }
                    } else {
                        tr.meter = MeterReading::default();
                    }
                }
            }
        }
        s.master.meter.peak = extra_master_peak;
        s.master.meter.average = extra_master_avg;
        s.master.meter.clipping = extra_master_clip;
        s
    }

    /// Unified 10 Hz live meter frame combining console backend meters with all active
    /// local/USB/virtual/browser audio inputs and patched mixer channel meters.
    pub fn live_meters(&self) -> LiveMetersFrame {
        let mut frame = self.backend().live_meters();
        let readings = self.audio_inputs.live_readings();
        let patched = self.audio_inputs.patched_track_readings();

        if !patched.is_empty() {
            let snap = self.backend().snapshot();
            let any_solo = snap.tracks.iter().any(|t| t.solo) || snap.returns.iter().any(|r| r.solo);
            let mut track_meters = frame.tracks.clone().unwrap_or_else(|| {
                snap.tracks.iter().map(|t| t.meter).collect()
            });
            let mut master_meter = frame.master.unwrap_or(snap.master.meter);
            let mut any_live_patched = false;

            for (idx, tr) in snap.tracks.iter().enumerate() {
                if let Some((src, reading)) = patched.get(&tr.name.to_ascii_lowercase())
                    && src.enabled
                    && !src.muted
                    && reading.active
                {
                    any_live_patched = true;
                    let audible = !tr.mute
                        && (!any_solo || tr.solo)
                        && (tr.monitoring == MonitorMode::In || tr.record_arm)
                        && tr.volume_db > -69.5;
                    let next_m = if audible {
                        let post_peak_db = reading.peak_dbfs + tr.volume_db;
                        let post_rms_db = reading.rms_dbfs + tr.volume_db;
                        let cl = reading.clipping || post_peak_db >= -0.3;
                        if tr.output.route_type == "Master" {
                            let m_pk = round_n(dbfs_to_meter(post_peak_db + snap.master.volume_db), 3);
                            let m_av = round_n(dbfs_to_meter(post_rms_db + snap.master.volume_db), 3);
                            master_meter.peak = master_meter.peak.max(m_pk);
                            master_meter.average = master_meter.average.max(m_av);
                            master_meter.clipping =
                                master_meter.clipping || cl || (post_peak_db + snap.master.volume_db >= -0.3);
                        }
                        MeterReading {
                            peak: round_n(dbfs_to_meter(post_peak_db), 3),
                            average: round_n(dbfs_to_meter(post_rms_db), 3),
                            clipping: cl,
                        }
                    } else {
                        MeterReading::default()
                    };
                    if idx < track_meters.len() {
                        track_meters[idx] = next_m;
                    }
                }
            }

            if any_live_patched {
                frame.fresh = true;
                frame.tracks = Some(track_meters);
                frame.master = Some(master_meter);
            }
        }

        if !readings.is_empty() {
            frame.fresh = true;
            frame.audio_inputs = Some(readings);
        }
        frame
    }

    pub fn touch(&self, track_name: &str) {
        self.touched
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(track_name.to_string(), Instant::now());
    }

    pub fn touched_tracks(&self) -> Vec<String> {
        let now = Instant::now();
        let mut guard = self.touched.write().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, ts| now.duration_since(*ts) < TOUCH_DURATION);
        guard.keys().cloned().collect()
    }

    pub fn session_notes(&self) -> String {
        let snap = self.snapshot();
        let mut notes = build_session_notes(&snap, &self.room, &self.mixes, &self.imports);
        if let Some(live_sec) = self.audio_inputs.session_notes_section() {
            notes.push_str("\n\n");
            notes.push_str(&live_sec);
        }
        notes
    }

    pub fn state_payload(&self) -> Value {
        let snap = self.snapshot();
        let mut diagnostics = diagnose_session(&snap);
        diagnostics.extend(self.audio_inputs.diagnostics());
        let console_cfg = self.console_settings.get();
        let midi_status = self.midi.connection_summary();
        let audio_summary = self.audio_inputs.summary_payload();

        let cur_song = self.mixes.current_song();
        let scene_idx = cur_song.as_ref().and_then(|cs| {
            snap.scenes
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(cs))
                .map(|s| s.index)
        });
        let mut songs_summary = BTreeMap::new();
        for sc in &snap.scenes {
            songs_summary.insert(sc.name.clone(), self.mixes.summary_for_song(&sc.name));
        }

        let applying_json = self
            .applying
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|a| json!({ "proposal_id": a.proposal_id, "states": a.states }));

        json!({
            "live": snap,
            "diagnostics": diagnostics,
            "ai": self.conversation.ai_info(),
            "busy": self.conversation.is_busy(),
            "usage": self.conversation.usage_summary(),
            "chat": self.conversation.chat_entries(),
            "proposals": self.conversation.proposals_map(),
            "proposal_order": self.conversation.proposal_order(),
            "applying": applying_json,
            "touched": self.touched_tracks(),
            "folders": folder_meta(),
            "colors": color_hex_map(),
            "room": self.room.facts(),
            "song_mix": {
                "song": cur_song,
                "scene_index": scene_idx,
                "songs": songs_summary,
            },
            "imports": self.imports.folders(),
            "console": console_cfg,
            "setup_needed": console_cfg.backend == "auto" && snap.backend == "simulated"
                && midi_status["saved_input"].is_null() && midi_status["saved_output"].is_null()
                && !self.home_dir.join("setup-complete").exists(),
            "midi": midi_status,
            "audio_inputs": audio_summary,
        })
    }

    pub async fn chat(&self, message: &str, extra_context: Option<&str>) -> Result<Option<ProposalRecord>> {
        let snap = self.snapshot();
        let prop = self.conversation.send(message, extra_context, &snap).await?;
        self.audit.log(
            "chat",
            json!({
                "message": message,
                "proposal_id": prop.as_ref().map(|p| p.id.clone()),
            }),
        );
        Ok(prop)
    }

    pub fn create_manual_proposal(
        &self,
        raw_actions: &[Value],
        say: Option<&str>,
    ) -> Result<ProposalRecord> {
        let _operation = self.conversation.begin_operation()?;
        let snap = self.snapshot();
        let summary = say.unwrap_or("");
        let prop = self
            .conversation
            .create_proposal(raw_actions, summary, Some("manual".into()), snap.tempo)?;
        if !summary.trim().is_empty() {
            self.conversation.add_chat_entry(
                "assistant",
                summary.trim(),
                Some("manual".into()),
                None,
                Some(prop.id.clone()),
            );
        }
        Ok(prop)
    }

    pub async fn apply_proposal(self: &Arc<Self>, proposal_id: &str) -> Result<ProposalRecord> {
        let _operation = self.conversation.begin_operation()?;
        let prop = self
            .conversation
            .get_proposal(proposal_id)
            .ok_or_else(|| NaveMixError::NotFound(format!("Proposal '{proposal_id}' not found.")))?;
        if prop.status != ProposalStatus::Pending {
            return Err(NaveMixError::Conflict(format!(
                "Proposal '{proposal_id}' is already {:?}.",
                prop.status
            )));
        }

        let actions = parse_and_validate_actions(&prop.actions)?;
        let n_steps = actions.len();
        self.conversation
            .update_proposal_status(proposal_id, ProposalStatus::Applying);
        {
            let mut app_guard = self.applying.write().unwrap_or_else(|e| e.into_inner());
            *app_guard = Some(ApplyingState {
                proposal_id: proposal_id.to_string(),
                states: vec!["waiting".to_string(); n_steps],
            });
        }

        let app_clone = Arc::clone(self);
        let pid = proposal_id.to_string();
        let outcomes = tokio::task::spawn_blocking(move || {
            let touch_cb = |name: &str| app_clone.touch(name);
            let pick_cb = |song: &str| {
                let _ = app_clone.pick_song_mix(Some(song));
            };
            let restore_cb = |song: &str, cp_id: &str| app_clone.restore_checkpoint(song, cp_id);

            let mut ex = Executor::new(
                app_clone.backend(),
                Some(Arc::clone(&app_clone.folders)),
                Some(Arc::clone(&app_clone.mixes)),
                Some(Arc::clone(&app_clone.imports)),
                app_clone.parts_dir.clone(),
            );
            ex.on_touch = Some(&touch_cb);
            ex.on_pick_song = Some(&pick_cb);
            ex.on_restore_checkpoint = Some(&restore_cb);

            run_actions(&actions, &mut ex, |idx, status_str, text| {
                let step_status = match status_str {
                    "working" => StepStatus::Working,
                    "done" => StepStatus::Done,
                    "check" => StepStatus::Check,
                    "failed" => StepStatus::Failed,
                    _ => StepStatus::Waiting,
                };
                app_clone.conversation.update_proposal_step(
                    &pid,
                    idx,
                    step_status,
                    text.map(str::to_string),
                    None,
                );
                if let Some(ref mut st) = *app_clone.applying.write().unwrap_or_else(|e| e.into_inner())
                    && idx < st.states.len()
                {
                    st.states[idx] = status_str.to_string();
                }
            })
        })
        .await;
        *self.applying.write().unwrap_or_else(|e| e.into_inner()) = None;
        let outcomes = outcomes.map_err(|e| {
            self.conversation.update_proposal_status(proposal_id, ProposalStatus::Incomplete);
            NaveMixError::Internal(format!("Execution interrupted. Check the board before retrying. {e}"))
        })?;

        for (idx, out) in outcomes.iter().enumerate() {
            if out.detail.is_some() {
                let st = if !out.ok {
                    StepStatus::Failed
                } else if out.partial {
                    StepStatus::Check
                } else {
                    StepStatus::Done
                };
                self.conversation.update_proposal_step(
                    proposal_id,
                    idx,
                    st,
                    Some(out.text.clone()),
                    out.detail.clone(),
                );
            }
        }

        let status = if outcomes.iter().all(|o| o.ok && !o.partial) {
            ProposalStatus::Applied
        } else {
            ProposalStatus::Incomplete
        };
        self.conversation.update_proposal_status(proposal_id, status);

        // Mirror updated faders/mutes to MIDI Output if connected
        let post_snap = self.snapshot();
        for tr in &post_snap.tracks {
            self.midi.send_volume_feedback(tr.index, tr.volume_db);
            self.midi.send_mute_feedback(tr.index, tr.mute);
        }

        let lines: Vec<String> = outcomes.iter().map(|o| o.text.clone()).collect();
        self.conversation.record_outcome(proposal_id, &lines, true);
        self.audit.log(
            "apply_proposal",
            json!({
                "proposal_id": proposal_id,
                "steps": outcomes.len(),
                "succeeded": outcomes.iter().filter(|o| o.ok).count(),
            }),
        );
        self.conversation.feed().emit("sync", json!({ "source": "proposal" }));

        self.conversation
            .get_proposal(proposal_id)
            .ok_or_else(|| NaveMixError::NotFound(format!("Proposal '{proposal_id}' disappeared.")))
    }

    pub fn dismiss_proposal(&self, proposal_id: &str) -> Result<ProposalRecord> {
        let _operation = self.conversation.begin_operation()?;
        if self.conversation.get_proposal(proposal_id).is_some_and(|p| p.status != ProposalStatus::Pending) {
            return Err(NaveMixError::Conflict("This slip is no longer awaiting review.".into()));
        }
        let updated = self
            .conversation
            .update_proposal_status(proposal_id, ProposalStatus::Dismissed)
            .ok_or_else(|| NaveMixError::NotFound(format!("Proposal '{proposal_id}' not found.")))?;
        self.conversation.record_outcome(proposal_id, &[], false);
        self.audit
            .log("dismiss_proposal", json!({ "proposal_id": proposal_id }));
        Ok(updated)
    }

    pub fn export_proposal_als(&self, proposal_id: &str) -> Result<(String, Vec<u8>)> {
        let _operation = self.conversation.begin_operation()?;
        let prop = self
            .conversation
            .get_proposal(proposal_id)
            .ok_or_else(|| NaveMixError::NotFound(format!("Proposal '{proposal_id}' not found.")))?;
        let actions = parse_and_validate_actions(&prop.actions)?;
        let snap = self.snapshot();
        let (rig_opt, _notes) = actions_to_rigspec(&actions, snap.tempo);
        let rig = rig_opt.ok_or_else(|| {
            NaveMixError::Validation(
                "This Change Slip only edits an open set and has no new tracks to export as an offline .als file.".into(),
            )
        })?;
        let (bytes, _warnings) = render_als(&rig)?;
        self.conversation
            .update_proposal_status(proposal_id, ProposalStatus::Exported);
        Ok((format!("navemix-{proposal_id}.als"), bytes))
    }

    pub async fn run_expert(self: &Arc<Self>, goal: &str) -> Result<ExpertOutcome> {
        run_expert_mode(
            goal,
            self.backend(),
            Arc::clone(&self.conversation),
            Arc::clone(&self.room),
            Arc::clone(&self.folders),
            Arc::clone(&self.mixes),
            Arc::clone(&self.imports),
            Arc::clone(&self.audit),
            self.parts_dir.clone(),
        )
        .await
    }

    /// Execute a direct console UI control command (fader drag, mute/solo, EQ drag, play/stop, transpose, etc.).
    pub fn direct_command(&self, cmd: &str, args: &Value) -> Result<Value> {
        let backend = self.backend();
        let idx = args["track_index"].as_u64().unwrap_or(0) as usize;
        let is_return = args["is_return"].as_bool().unwrap_or(false);

        let res = match cmd {
            "set_volume" => {
                let db = args["db"].as_f64().unwrap_or(0.0);
                let out = backend.set_volume(idx, db, is_return)?;
                self.sync_current_song_track(idx, is_return);
                if !is_return {
                    self.midi.send_volume_feedback(idx, db);
                }
                out
            }
            "set_pan" => {
                let pan = args["pan"].as_f64().unwrap_or(0.0);
                let out = backend.set_pan(idx, pan, is_return)?;
                self.sync_current_song_track(idx, is_return);
                out
            }
            "set_mute" => {
                let on = args["on"].as_bool().unwrap_or(false);
                let out = backend.set_mute(idx, on, is_return)?;
                self.sync_current_song_track(idx, is_return);
                if !is_return {
                    self.midi.send_mute_feedback(idx, on);
                }
                out
            }
            "set_solo" => {
                let on = args["on"].as_bool().unwrap_or(false);
                backend.set_solo(idx, on, is_return)?
            }
            "set_send" => {
                let ret_idx = args["return_index"].as_u64().unwrap_or(0) as usize;
                let db = args["db"].as_f64().unwrap_or(-70.0);
                let out = backend.set_send(idx, ret_idx, db, is_return)?;
                self.sync_current_song_track(idx, is_return);
                out
            }
            "set_record_arm" => {
                let on = args["on"].as_bool().unwrap_or(false);
                backend.set_record_arm(idx, on)?
            }
            "set_monitoring" => {
                let mode_str = args["mode"].as_str().unwrap_or("in");
                let mode = match mode_str.to_ascii_lowercase().as_str() {
                    "in" => MonitorMode::In,
                    "auto" => MonitorMode::Auto,
                    _ => MonitorMode::Off,
                };
                backend.set_monitoring(idx, mode)?
            }
            "set_input" => {
                let t = args["type"].as_str().unwrap_or("No Input");
                let ch = args["channel"].as_str().unwrap_or("");
                let source_id = args["source_id"].as_str().filter(|s| !s.trim().is_empty());
                let track_name = self
                    .snapshot()
                    .tracks
                    .get(idx)
                    .map(|tr| tr.name.clone())
                    .unwrap_or_default();

                if let Some(sid) = source_id {
                    let src_label = self
                        .audio_inputs
                        .settings()
                        .sources
                        .into_iter()
                        .find(|s| s.id == sid)
                        .map(|s| s.label)
                        .unwrap_or_else(|| ch.to_string());
                    if !track_name.is_empty() {
                        let _ = self.audio_inputs.set_route_for_track(&track_name, Some(sid));
                    }
                    backend.set_input(idx, "Ext. In", &src_label)?
                } else {
                    if !track_name.is_empty() {
                        let _ = self.audio_inputs.set_route_for_track(&track_name, None);
                    }
                    backend.set_input(idx, t, ch)?
                }
            }
            "set_output" => {
                let t = args["type"].as_str().unwrap_or("Master");
                let ch = args["channel"].as_str().unwrap_or("");
                backend.set_output(idx, t, ch, is_return)?
            }
            "set_eq_band" => {
                let band = match args.get("band") {
                    None => 1,
                    Some(value) => value.as_u64().and_then(|n| u8::try_from(n).ok())
                        .ok_or_else(|| NaveMixError::Validation("Invalid EQ band.".into()))?,
                };
                let on = args.get("on").and_then(Value::as_bool);
                let ft: Option<EqFilterType> = args
                    .get("type")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let freq = args.get("freq_hz").and_then(Value::as_f64);
                let gain = args.get("gain_db").and_then(Value::as_f64);
                let q = args.get("q").and_then(Value::as_f64);
                let out = backend.set_eq_band(idx, band, on, ft, freq, gain, q, is_return)?;
                self.sync_current_song_track(idx, is_return);
                out
            }
            "reset_eq" => {
                let out = backend.reset_eq(idx, is_return)?;
                self.sync_current_song_track(idx, is_return);
                out
            }
            "load_device" => {
                let dev = args["device_name"]
                    .as_str()
                    .or_else(|| args["device"].as_str())
                    .unwrap_or("EQ Eight");
                let preset = args["preset"].as_str();
                backend.load_device(idx, dev, preset, is_return)?
            }
            "remove_device" => {
                let dev = args["device_name"]
                    .as_str()
                    .or_else(|| args["device"].as_str())
                    .unwrap_or("");
                backend.remove_device(idx, dev, is_return)?
            }
            "set_effect_macro" => {
                let dev = args["device_name"]
                    .as_str()
                    .or_else(|| args["device"].as_str())
                    .unwrap_or("");
                let mname = args["macro_name"].as_str().unwrap_or("");
                let val = args["value"].clone();
                backend.set_effect_macro(idx, dev, mname, val, is_return)?
            }
            "set_track_color" => {
                let color = args["color"].as_str().unwrap_or("slate");
                backend.set_track_color(idx, color, is_return)?
            }
            "create_track" => {
                let name = args["name"].as_str().unwrap_or("New Track");
                let kind = if args["kind"].as_str() == Some("midi") {
                    TrackKind::Midi
                } else {
                    TrackKind::Audio
                };
                backend.create_track(name, kind)?
            }
            "rename_track" => {
                let new_name = args["new_name"].as_str().unwrap_or("Track");
                backend.rename_track(idx, new_name, is_return)?
            }
            "delete_track" => backend.delete_track(idx, is_return)?,
            "play" => backend.play()?,
            "stop" => backend.stop()?,
            "set_tempo" => {
                let bpm = args["bpm"].as_f64().unwrap_or(120.0);
                backend.set_tempo(bpm)?
            }
            "create_scene" => {
                let name = args["name"].as_str().unwrap_or("New Song");
                let bpm = args["bpm"].as_f64();
                let pos = args["index"].as_u64().map(|v| v as usize);
                backend.create_scene(name, bpm, pos)?
            }
            "delete_scene" => {
                let sidx = args["scene_index"].as_u64().unwrap_or(0) as usize;
                backend.delete_scene(sidx)?
            }
            "fire_scene" => {
                let sidx = args["scene_index"].as_u64().unwrap_or(0) as usize;
                let snap = self.snapshot();
                if let Some(sc) = snap.scenes.get(sidx) {
                    self.pick_song_mix(Some(&sc.name))?;
                }
                backend.fire_scene(sidx)?
            }
            "next_scene" => {
                let res = backend.next_scene()?;
                if let Some(name) = res["name"].as_str() {
                    self.pick_song_mix(Some(name))?;
                }
                res
            }
            "transpose_song" | "transpose_scene" => {
                let sidx = args["scene_index"].as_u64().unwrap_or(0) as usize;
                let semis = args["semitones"].as_i64().unwrap_or(0) as i32;
                let snap = self.snapshot();
                let skip = self.folders.skip_track_indices(&snap);
                backend.transpose_scene(sidx, semis, Some(&skip))?
            }
            "undo" => backend.undo()?,
            other => {
                return Err(NaveMixError::Validation(format!(
                    "Unknown direct console command '{other}'."
                )));
            }
        };

        Ok(res)
    }

    fn sync_current_song_track(&self, track_index: usize, is_return: bool) {
        if is_return {
            return;
        }
        let Some(cur_song) = self.mixes.current_song() else {
            return;
        };
        let snap = self.snapshot();
        if let Some(tr) = snap.tracks.get(track_index) {
            self.mixes
                .save_song_mix(&cur_song, SongMixMemory::extract_from_snapshot(&snap));
            self.touch(&tr.name);
        }
    }

    pub fn pick_song_mix(&self, song_name: Option<&str>) -> Result<()> {
        let snap = self.snapshot();
        if let Some(prev) = self.mixes.current_song() {
            if song_name.is_some_and(|name| name.trim() == prev) {
                return Ok(());
            }
            self.mixes
                .save_song_mix(&prev, SongMixMemory::extract_from_snapshot(&snap));
        }
        let clean = song_name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if let Some(ref target) = clean
            && let Some(saved) = self.mixes.get_song_mix(target)
        {
            self.apply_song_mix_to_backend(&saved)?;
        }
        self.conversation.invalidate_pending("The song mix changed.");
        self.mixes.set_current_song(clean);
        Ok(())
    }

    pub fn restore_checkpoint(&self, song_name: &str, cp_id: &str) -> Result<()> {
        let cp = self
            .mixes
            .find_checkpoint(song_name, cp_id)
            .ok_or_else(|| NaveMixError::NotFound(format!("Snapshot '{cp_id}' not found.")))?;
        let snap = self.snapshot();
        self.mixes.save_checkpoint(
            song_name,
            "Auto-save before restore",
            SongMixMemory::extract_from_snapshot(&snap),
        );
        self.conversation.invalidate_pending("The operator recalled a snapshot.");
        self.apply_song_mix_to_backend(&cp.mix)?;
        self.mixes.save_song_mix(song_name, cp.mix);
        self.mixes.set_current_song(Some(song_name.to_string()));
        Ok(())
    }

    fn apply_song_mix_to_backend(&self, mix: &SongMixData) -> Result<()> {
        let backend = self.backend();
        let snap = self.snapshot();
        let mut failed = Vec::new();
        for tr in &snap.tracks {
            let Some(tv) = mix.tracks.get(&tr.name.to_ascii_lowercase()) else { continue };
            let mut check = |control: &str, result: Result<Value>| {
                if let Err(err) = result {
                    failed.push(format!("{} {control} ({err})", tr.name));
                }
            };
            if tr.volume_db != tv.volume_db {
                check("level", backend.set_volume(tr.index, tv.volume_db, false));
            }
            if tr.pan != tv.pan {
                check("pan", backend.set_pan(tr.index, tv.pan, false));
            }
            if tr.mute != tv.mute {
                check("mute", backend.set_mute(tr.index, tv.mute, false));
            }
            for (rname, &sdb) in &tv.sends {
                if let Some(ret) = snap.returns.iter().find(|r| r.name.eq_ignore_ascii_case(rname)) {
                    check("send", backend.set_send(tr.index, ret.index, sdb, false));
                } else {
                    check("send", Err(NaveMixError::NotFound(format!("Missing return {rname}"))));
                }
            }
            if let Some(ref eq) = tv.eq {
                check("EQ reset", backend.reset_eq(tr.index, false));
                for b in &eq.bands {
                    check("EQ", backend.set_eq_band(
                        tr.index, b.band, Some(b.on), Some(b.filter_type),
                        Some(b.freq_hz), Some(b.gain_db), Some(b.q), false,
                    ));
                }
            }
        }
        if let Some(first) = failed.first() {
            return Err(NaveMixError::Backend(format!(
                "Mix recall incomplete. {} controls failed, including {first}. Check the board.", failed.len()
            )));
        }
        Ok(())
    }

    pub fn handle_song_mix_op(
        &self,
        op: &str,
        song: Option<&str>,
        label: Option<&str>,
        checkpoint_id: Option<&str>,
    ) -> Result<()> {
        let snap = self.snapshot();
        let target_song = song
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.mixes.current_song())
            .or_else(|| snap.scenes.first().map(|s| s.name.clone()))
            .unwrap_or_else(|| "Default".into());

        match op {
            "pick" => self.pick_song_mix(song),
            "checkpoint" => {
                let lbl = label.unwrap_or("Saved mix");
                self.mixes.save_checkpoint(
                    &target_song,
                    lbl,
                    SongMixMemory::extract_from_snapshot(&snap),
                );
                Ok(())
            }
            "restore" => {
                let cid = checkpoint_id.ok_or_else(|| {
                    NaveMixError::Validation("checkpoint_id is required to restore.".into())
                })?;
                self.restore_checkpoint(&target_song, cid)
            }
            "delete" => {
                let cid = checkpoint_id.ok_or_else(|| {
                    NaveMixError::Validation("checkpoint_id is required to delete.".into())
                })?;
                self.mixes.delete_checkpoint(&target_song, cid);
                Ok(())
            }
            other => Err(NaveMixError::Validation(format!("Unknown song-mix op '{other}'."))),
        }
    }

    pub async fn import_folder(
        &self,
        folder: &str,
        note: &str,
        report_only: bool,
    ) -> Result<Value> {
        let f_owned = folder.to_string();
        let analysis = tokio::task::spawn_blocking(move || analyze_import_folder(&f_owned))
            .await
            .map_err(|e| NaveMixError::Internal(format!("Folder scan task failed: {e}")))??;

        let folder_name = analysis["folder_name"].as_str().unwrap_or("Stems");
        let mut file_map = BTreeMap::new();
        if let Some(obj) = analysis["file_map"].as_object() {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    file_map.insert(k.clone(), s.to_string());
                }
            }
        }
        self.imports.register(folder_name, &file_map);

        if report_only {
            return Ok(analysis);
        }

        let report = analysis["report"].as_str().unwrap_or("");
        let user_msg = if note.trim().is_empty() {
            format!("Import stems from \"{folder_name}\" onto our church part tracks.")
        } else {
            format!("Import stems from \"{folder_name}\": {}", note.trim())
        };
        let _ = self.chat(&user_msg, Some(report)).await?;
        Ok(json!({
            "analysis": analysis,
            "state": self.state_payload(),
        }))
    }

    pub fn browse_folders(&self, path: Option<&str>) -> Result<Value> {
        browse_folder(path)
    }

    // --- Console Configuration & Discovery ---

    pub fn console_config_payload(&self) -> Value {
        let snap = self.snapshot();
        let cfg = self.console_settings.get();
        json!({
            "catalog": console_catalog(),
            "config": cfg,
            "active_backend": snap.backend,
            "connected": snap.connected,
            "error": snap.backend_error,
        })
    }

    pub fn update_console_config(&self, next: ConsoleSettings, verify: bool) -> Result<Value> {
        if verify && !console_catalog().iter().any(|entry| entry["id"] == next.backend) {
            return Err(NaveMixError::Validation("Choose a supported console.".into()));
        }
        let new_backend = build_backend_from_config(&next);
        if verify && !new_backend.ping() {
            return Err(NaveMixError::BackendUnavailable(format!(
                "No reply from {}:{}. Check power, network and address, then try again. Your current console is unchanged.",
                next.host, next.port
            )));
        }
        let saved = self.console_settings.update(next)?;

        self.set_backend(new_backend);
        self.audit.log(
            "console_switch",
            json!({
                "backend": saved.backend,
                "host": saved.host,
                "port": saved.port,
                "channels": saved.channels,
            }),
        );
        self.conversation.feed().emit("sync", json!({ "source": "console_switch" }));
        Ok(json!({
            "console": self.console_config_payload(),
            "state": self.state_payload(),
        }))
    }

    pub async fn test_console_connection(&self, backend: String, host: String, port: u16) -> Result<Value> {
        let res = tokio::task::spawn_blocking(move || probe_console(&backend, &host, port))
            .await
            .map_err(|e| NaveMixError::Internal(format!("Console probe failed: {e}")))?;
        Ok(serde_json::to_value(res)?)
    }

    pub async fn scan_network_consoles(&self) -> Result<Value> {
        let found = tokio::task::spawn_blocking(scan_church_network)
            .await
            .map_err(|e| NaveMixError::Internal(format!("Network scan failed: {e}")))?;
        Ok(json!({ "discovered": found }))
    }

    // --- AI Accounts & Subscriptions ---

    pub async fn ai_accounts_payload(&self, refresh: bool) -> Value {
        let subs = detect_subscriptions(refresh).await;
        let keys = self.ai_settings.masked_keys();
        let cfg = self.ai_settings.get();
        let mut providers_out = Vec::new();

        for mut entry in provider_catalog() {
            let id = entry["id"].as_str().unwrap_or("").to_string();
            let mode = entry["mode"].as_str().unwrap_or("local");
            let status = match mode {
                "subscription" => {
                    if let Some(st) = subs.get(&id) {
                        json!({
                            "installed": st.installed,
                            "logged_in": st.logged_in,
                            "detail": st.detail,
                        })
                    } else {
                        json!({
                            "installed": false,
                            "logged_in": false,
                            "detail": "Not detected",
                        })
                    }
                }
                "api" => {
                    let evar = entry["env_var"].as_str().unwrap_or("");
                    if let Some(k) = keys.get(evar) {
                        json!({
                            "installed": true,
                            "logged_in": k.configured,
                            "detail": if k.configured {
                                format!("API key configured ({})", k.hint)
                            } else {
                                "No API key saved".into()
                            },
                            "source": k.source,
                            "hint": k.hint,
                        })
                    } else {
                        json!({ "installed": true, "logged_in": false, "detail": "No API key saved" })
                    }
                }
                _ => json!({
                    "installed": true,
                    "logged_in": true,
                    "detail": "Always ready offline",
                }),
            };
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("status".into(), status);
            }
            providers_out.push(entry);
        }

        json!({
            "active": self.conversation.ai_info(),
            "configured_provider": cfg.provider,
            "configured_model": cfg.model,
            "gloo_tradition": cfg.gloo_tradition,
            "terms_notice": "NaveMix connects only through official vendor CLIs (Claude Code, OpenAI Codex, Google Antigravity CLI, Gemini CLI) or your own API keys — never cookie scraping or unofficial token extraction.",
            "providers": providers_out,
        })
    }

    pub async fn update_ai_config(
        &self,
        provider: Option<String>,
        model: Option<String>,
        api_keys: Option<HashMap<String, Option<String>>>,
        gloo_tradition: Option<String>,
    ) -> Value {
        let updated = self
            .ai_settings
            .update(provider, model, api_keys, gloo_tradition);
        let env_map: HashMap<String, String> = std::env::vars().collect();
        match resolve_provider(&env_map, &updated, true).await {
            Ok(p) => self.conversation.set_provider(p, None),
            Err(e) => self
                .conversation
                .set_provider(Arc::new(DemoRuleProvider), Some(e.to_string())),
        }
        let accounts = self.ai_accounts_payload(false).await;
        json!({
            "accounts": accounts,
            "state": self.state_payload(),
        })
    }

    pub fn launch_ai_login(&self, provider_id: &str) -> Result<Value> {
        launch_subscription_login(provider_id)
    }

    pub async fn launch_ai_logout(&self, provider_id: &str) -> Result<Value> {
        let res = launch_subscription_logout(provider_id).await?;
        let accounts = self.ai_accounts_payload(true).await;
        Ok(json!({
            "result": res,
            "accounts": accounts,
            "state": self.state_payload(),
        }))
    }

    pub async fn test_ai_connection(&self) -> Result<Value> {
        let p = self.conversation.provider();
        test_provider_connection(p.as_ref()).await
    }

    // --- Live Multi-Source Audio Input Integration ---

    /// Ensure the mixer track targeted by an audio input source is flagged as Ext. In.
    pub fn sync_audio_source_to_board(&self, source: &crate::storage::AudioInputSourceConfig) {
        if let Some(ref target_name) = source.route_to_track {
            let snap = self.backend().snapshot();
            if let Some(tr) = snap
                .tracks
                .iter()
                .find(|t| t.name.eq_ignore_ascii_case(target_name))
            {
                let _ = self.backend().set_input(tr.index, "Ext. In", &source.label);
            }
        }
    }

    /// One-click: create (or reuse) a mixer channel strip for a live audio input source,
    /// turn live monitoring On, load EQ Eight, and patch the live audio stream to it.
    pub fn create_track_from_audio_source(&self, source_id: &str) -> Result<Value> {
        let src = self
            .audio_inputs
            .settings()
            .sources
            .into_iter()
            .find(|s| s.id == source_id)
            .ok_or_else(|| {
                NaveMixError::NotFound(format!("Audio input source '{source_id}' not found."))
            })?;

        let snap = self.backend().snapshot();
        let track_name = src.label.clone();
        let track_idx = if let Some(existing) = snap
            .tracks
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(&track_name))
        {
            existing.index
        } else {
            let created = self.backend().create_track(&track_name, TrackKind::Audio)?;
            let idx = created["index"].as_u64().unwrap_or(snap.tracks.len() as u64) as usize;
            let _ = self.backend().load_device(idx, "EQ Eight", None, false);
            idx
        };

        let _ = self.backend().set_input(track_idx, "Ext. In", &src.label);
        let _ = self.backend().set_monitoring(track_idx, MonitorMode::In);
        self.audio_inputs
            .set_route_for_track(&track_name, Some(source_id))?;
        self.touch(&track_name);
        self.conversation
            .feed()
            .emit("sync", json!({ "source": "audio_input" }));

        Ok(json!({
            "track_index": track_idx,
            "track_name": track_name,
            "audio": self.audio_inputs.status_payload(),
            "state": self.state_payload(),
        }))
    }
}
