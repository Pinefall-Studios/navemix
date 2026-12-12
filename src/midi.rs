//! Native cross-platform MIDI controller & console MIDI bridge (CoreMIDI / WinMM / ALSA via `midir`)
//! with presets for Mackie/X-Touch, Yamaha, Allen & Heath, Custom CC, real-time MIDI Learn, and motorized fader feedback.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::{NaveMixError, Result};
use crate::models::{db_to_percent, percent_to_db, utc_now_iso};
use crate::storage::{MidiMapping, MidiMsgKind, MidiSettingsStore, MidiTargetAction};

const MAX_ACTIVITY: usize = 24;
const LEARN_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedMidi {
    pub channel: u8, // 1..=16
    pub kind: MidiMsgKind,
    pub number: u8,
    pub value: u16, // 0..127 for CC/Note/PC, 0..16383 for PitchBend
    pub note_off: bool,
}

/// Pure MIDI message parser (channel voice messages: CC, Note On/Off, Pitch Bend, Program Change).
pub fn parse_midi_bytes(msg: &[u8]) -> Option<ParsedMidi> {
    if msg.is_empty() {
        return None;
    }
    let status = msg[0];
    if status >= 0xF0 {
        return None; // ignore SysEx/Clock/ActiveSensing
    }
    let kind_nibble = status & 0xF0;
    let channel = (status & 0x0F) + 1;

    match kind_nibble {
        0xB0 if msg.len() >= 3 => Some(ParsedMidi {
            channel,
            kind: MidiMsgKind::Cc,
            number: msg[1] & 0x7F,
            value: (msg[2] & 0x7F) as u16,
            note_off: false,
        }),
        0x90 if msg.len() >= 3 => {
            let vel = msg[2] & 0x7F;
            Some(ParsedMidi {
                channel,
                kind: MidiMsgKind::Note,
                number: msg[1] & 0x7F,
                value: vel as u16,
                note_off: vel == 0,
            })
        }
        0x80 if msg.len() >= 3 => Some(ParsedMidi {
            channel,
            kind: MidiMsgKind::Note,
            number: msg[1] & 0x7F,
            value: 0,
            note_off: true,
        }),
        0xE0 if msg.len() >= 3 => {
            let lsb = (msg[1] & 0x7F) as u16;
            let msb = (msg[2] & 0x7F) as u16;
            Some(ParsedMidi {
                channel,
                kind: MidiMsgKind::PitchBend,
                number: 0,
                value: (msb << 7) | lsb,
                note_off: false,
            })
        }
        0xC0 if msg.len() >= 2 => Some(ParsedMidi {
            channel,
            kind: MidiMsgKind::ProgramChange,
            number: msg[1] & 0x7F,
            value: (msg[1] & 0x7F) as u16,
            note_off: false,
        }),
        _ => None,
    }
}

/// Encode an outgoing MIDI message for a given mapping & normalized value (0.0..1.0) or boolean toggle.
pub fn encode_midi_feedback(mapping: &MidiMapping, norm: f64, bool_on: bool) -> Vec<u8> {
    let ch = mapping.channel.saturating_sub(1) & 0x0F;
    match mapping.kind {
        MidiMsgKind::PitchBend => {
            let v14 = (norm.clamp(0.0, 1.0) * 16383.0).round() as u16;
            let lsb = (v14 & 0x7F) as u8;
            let msb = ((v14 >> 7) & 0x7F) as u8;
            vec![0xE0 | ch, lsb, msb]
        }
        MidiMsgKind::Cc => {
            let v7 = (norm.clamp(0.0, 1.0) * 127.0).round() as u8;
            vec![0xB0 | ch, mapping.number & 0x7F, v7]
        }
        MidiMsgKind::Note => {
            let vel = if bool_on { 0x7F } else { 0x00 };
            vec![0x90 | ch, mapping.number & 0x7F, vel]
        }
        MidiMsgKind::ProgramChange => {
            vec![0xC0 | ch, mapping.number & 0x7F]
        }
    }
}

pub fn default_mappings_for_profile(profile: &str) -> Vec<MidiMapping> {
    let mut out = Vec::new();
    match profile {
        "yamaha_midi" => {
            for i in 0..8 {
                out.push(MidiMapping {
                    id: format!("ym_vol_{i}"),
                    label: format!("Channel {} Fader", i + 1),
                    channel: (i as u8) + 1,
                    kind: MidiMsgKind::Cc,
                    number: 7,
                    action: MidiTargetAction::SetVolume,
                    track_index: Some(i),
                    scene_index: None,
                });
                out.push(MidiMapping {
                    id: format!("ym_mute_{i}"),
                    label: format!("Channel {} Mute", i + 1),
                    channel: 1,
                    kind: MidiMsgKind::Cc,
                    number: 16 + i as u8,
                    action: MidiTargetAction::SetMute,
                    track_index: Some(i),
                    scene_index: None,
                });
            }
            for s in 0..4 {
                out.push(MidiMapping {
                    id: format!("ym_scene_{s}"),
                    label: format!("Recall Song / Scene {}", s + 1),
                    channel: 1,
                    kind: MidiMsgKind::ProgramChange,
                    number: s as u8,
                    action: MidiTargetAction::FireScene,
                    track_index: None,
                    scene_index: Some(s),
                });
            }
        }
        "allen_heath_midi" => {
            for i in 0..8 {
                out.push(MidiMapping {
                    id: format!("ah_vol_{i}"),
                    label: format!("Channel {} Fader", i + 1),
                    channel: (i as u8) + 1,
                    kind: MidiMsgKind::Cc,
                    number: 7,
                    action: MidiTargetAction::SetVolume,
                    track_index: Some(i),
                    scene_index: None,
                });
                out.push(MidiMapping {
                    id: format!("ah_mute_{i}"),
                    label: format!("Channel {} Mute", i + 1),
                    channel: 1,
                    kind: MidiMsgKind::Note,
                    number: i as u8,
                    action: MidiTargetAction::SetMute,
                    track_index: Some(i),
                    scene_index: None,
                });
            }
            for s in 0..4 {
                out.push(MidiMapping {
                    id: format!("ah_scene_{s}"),
                    label: format!("Recall Scene {}", s + 1),
                    channel: 1,
                    kind: MidiMsgKind::ProgramChange,
                    number: s as u8,
                    action: MidiTargetAction::FireScene,
                    track_index: None,
                    scene_index: Some(s),
                });
            }
        }
        "custom_cc" => {
            for i in 0..8 {
                out.push(MidiMapping {
                    id: format!("cc_vol_{i}"),
                    label: format!("Track {} Fader (CC {})", i + 1, i + 1),
                    channel: 1,
                    kind: MidiMsgKind::Cc,
                    number: (i as u8) + 1,
                    action: MidiTargetAction::SetVolume,
                    track_index: Some(i),
                    scene_index: None,
                });
                out.push(MidiMapping {
                    id: format!("cc_mute_{i}"),
                    label: format!("Track {} Mute (CC {})", i + 1, 21 + i),
                    channel: 1,
                    kind: MidiMsgKind::Cc,
                    number: 21 + i as u8,
                    action: MidiTargetAction::SetMute,
                    track_index: Some(i),
                    scene_index: None,
                });
            }
            out.push(MidiMapping {
                id: "cc_play".into(),
                label: "Play / Stop".into(),
                channel: 1,
                kind: MidiMsgKind::Note,
                number: 36,
                action: MidiTargetAction::PlayStop,
                track_index: None,
                scene_index: None,
            });
            out.push(MidiMapping {
                id: "cc_next".into(),
                label: "Next Song".into(),
                channel: 1,
                kind: MidiMsgKind::Note,
                number: 37,
                action: MidiTargetAction::NextSong,
                track_index: None,
                scene_index: None,
            });
        }
        _ => {
            // Default: Mackie Control / Behringer X-Touch
            for i in 0..8 {
                out.push(MidiMapping {
                    id: format!("mcu_vol_{i}"),
                    label: format!("Fader {} (Mackie PitchBend Ch {})", i + 1, i + 1),
                    channel: (i as u8) + 1,
                    kind: MidiMsgKind::PitchBend,
                    number: 0,
                    action: MidiTargetAction::SetVolume,
                    track_index: Some(i),
                    scene_index: None,
                });
                out.push(MidiMapping {
                    id: format!("mcu_mute_{i}"),
                    label: format!("Mute {} (Note {})", i + 1, 16 + i),
                    channel: 1,
                    kind: MidiMsgKind::Note,
                    number: 16 + i as u8,
                    action: MidiTargetAction::SetMute,
                    track_index: Some(i),
                    scene_index: None,
                });
                out.push(MidiMapping {
                    id: format!("mcu_solo_{i}"),
                    label: format!("Solo {} (Note {})", i + 1, 8 + i),
                    channel: 1,
                    kind: MidiMsgKind::Note,
                    number: 8 + i as u8,
                    action: MidiTargetAction::SetSolo,
                    track_index: Some(i),
                    scene_index: None,
                });
            }
            out.push(MidiMapping {
                id: "mcu_play".into(),
                label: "Play / Stop (Note 94)".into(),
                channel: 1,
                kind: MidiMsgKind::Note,
                number: 94,
                action: MidiTargetAction::PlayStop,
                track_index: None,
                scene_index: None,
            });
            out.push(MidiMapping {
                id: "mcu_next".into(),
                label: "Next Song (Note 91)".into(),
                channel: 1,
                kind: MidiMsgKind::Note,
                number: 91,
                action: MidiTargetAction::NextSong,
                track_index: None,
                scene_index: None,
            });
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct MidiActivityEvent {
    pub direction: String, // "in" | "out"
    pub channel: u8,
    pub kind: MidiMsgKind,
    pub number: u8,
    pub value: u16,
    pub summary: String,
    pub ts: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MidiLearnRequest {
    pub label: String,
    pub action: MidiTargetAction,
    #[serde(default)]
    pub track_index: Option<usize>,
    #[serde(default)]
    pub scene_index: Option<usize>,
}

#[derive(Debug, Clone)]
pub enum MidiDispatch {
    SetVolume { track_index: usize, db: f64 },
    ToggleMute { track_index: usize },
    ToggleSolo { track_index: usize },
    SetPan { track_index: usize, pan: f64 },
    FireScene { scene_index: usize },
    NextSong,
    PlayStop,
}

pub type MidiDispatchFn = Arc<dyn Fn(MidiDispatch) + Send + Sync>;
pub type MidiEventNotifyFn = Arc<dyn Fn(&str, Value) + Send + Sync>;

struct ActiveConnections {
    input_name: Option<String>,
    _input_conn: Option<MidiInputConnection<()>>,
    output_name: Option<String>,
    output_conn: Option<MidiOutputConnection>,
}

struct LearnState {
    request: MidiLearnRequest,
    started_at: Instant,
}

pub struct MidiManager {
    store: Arc<MidiSettingsStore>,
    conns: Mutex<ActiveConnections>,
    activity: RwLock<VecDeque<MidiActivityEvent>>,
    learn: Mutex<Option<LearnState>>,
    dispatch: RwLock<Option<MidiDispatchFn>>,
    notify: RwLock<Option<MidiEventNotifyFn>>,
}

impl MidiManager {
    pub fn new(store: Arc<MidiSettingsStore>) -> Arc<Self> {
        let mut settings = store.get();
        if settings.mappings.is_empty() {
            settings.mappings = default_mappings_for_profile(&settings.profile);
            store.save(settings);
        }
        Arc::new(Self {
            store,
            conns: Mutex::new(ActiveConnections {
                input_name: None,
                _input_conn: None,
                output_name: None,
                output_conn: None,
            }),
            activity: RwLock::new(VecDeque::with_capacity(MAX_ACTIVITY)),
            learn: Mutex::new(None),
            dispatch: RwLock::new(None),
            notify: RwLock::new(None),
        })
    }

    pub fn set_handlers(&self, dispatch: MidiDispatchFn, notify: MidiEventNotifyFn) {
        *self.dispatch.write().unwrap_or_else(|e| e.into_inner()) = Some(dispatch);
        *self.notify.write().unwrap_or_else(|e| e.into_inner()) = Some(notify);
    }

    pub fn list_ports() -> (Vec<String>, Vec<String>) {
        let inputs = MidiInput::new("NaveMix-Scan")
            .ok()
            .map(|mi| {
                mi.ports()
                    .iter()
                    .filter_map(|p| mi.port_name(p).ok())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let outputs = MidiOutput::new("NaveMix-Scan")
            .ok()
            .map(|mo| {
                mo.ports()
                    .iter()
                    .filter_map(|p| mo.port_name(p).ok())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        (inputs, outputs)
    }

    fn push_activity(&self, ev: MidiActivityEvent) {
        let mut guard = self.activity.write().unwrap_or_else(|e| e.into_inner());
        guard.push_front(ev.clone());
        while guard.len() > MAX_ACTIVITY {
            guard.pop_back();
        }
        drop(guard);
        if let Some(ref cb) = *self.notify.read().unwrap_or_else(|e| e.into_inner()) {
            cb("midi", serde_json::to_value(&ev).unwrap_or(Value::Null));
        }
    }

    pub fn apply_saved_ports(self: &Arc<Self>) {
        let cfg = self.store.get();
        let _ = self.connect_ports(cfg.input_port.as_deref(), cfg.output_port.as_deref());
    }

    pub fn connect_ports(
        self: &Arc<Self>,
        input_port: Option<&str>,
        output_port: Option<&str>,
    ) -> Result<()> {
        let mut conns = self.conns.lock().unwrap_or_else(|e| e.into_inner());

        // Drop old connections before opening new ones
        conns._input_conn = None;
        conns.input_name = None;
        conns.output_conn = None;
        conns.output_name = None;

        if let Some(in_name) = input_port.filter(|s| !s.trim().is_empty()) {
            let mut midi_in = MidiInput::new("NaveMix-In")
                .map_err(|e| NaveMixError::Backend(format!("MIDI input init failed: {e}")))?;
            midi_in.ignore(Ignore::SysexAndTime);
            let target = midi_in
                .ports()
                .into_iter()
                .find(|p| midi_in.port_name(p).ok().as_deref() == Some(in_name))
                .ok_or_else(|| {
                    NaveMixError::NotFound(format!("MIDI input port '{in_name}' not found."))
                })?;

            let mgr_weak = Arc::downgrade(self);
            let conn = midi_in
                .connect(
                    &target,
                    "navemix-in",
                    move |_stamp, raw, _| {
                        if let Some(mgr) = mgr_weak.upgrade() {
                            mgr.handle_incoming_bytes(raw);
                        }
                    },
                    (),
                )
                .map_err(|e| NaveMixError::Backend(format!("Failed to open MIDI input '{in_name}': {e}")))?;

            conns._input_conn = Some(conn);
            conns.input_name = Some(in_name.to_string());
        }

        if let Some(out_name) = output_port.filter(|s| !s.trim().is_empty()) {
            let midi_out = MidiOutput::new("NaveMix-Out")
                .map_err(|e| NaveMixError::Backend(format!("MIDI output init failed: {e}")))?;
            let target = midi_out
                .ports()
                .into_iter()
                .find(|p| midi_out.port_name(p).ok().as_deref() == Some(out_name))
                .ok_or_else(|| {
                    NaveMixError::NotFound(format!("MIDI output port '{out_name}' not found."))
                })?;

            let conn = midi_out
                .connect(&target, "navemix-out")
                .map_err(|e| NaveMixError::Backend(format!("Failed to open MIDI output '{out_name}': {e}")))?;

            conns.output_conn = Some(conn);
            conns.output_name = Some(out_name.to_string());
        }

        Ok(())
    }

    pub fn start_learn(&self, req: MidiLearnRequest) {
        let mut guard = self.learn.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(LearnState {
            request: req,
            started_at: Instant::now(),
        });
    }

    pub fn cancel_learn(&self) {
        *self.learn.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Process raw MIDI bytes (callable both from CoreMIDI callback AND deterministic unit tests!).
    pub fn handle_incoming_bytes(&self, raw: &[u8]) {
        let Some(parsed) = parse_midi_bytes(raw) else {
            return;
        };
        if parsed.note_off {
            return;
        }

        // 1. Check MIDI Learn mode first
        {
            let mut lguard = self.learn.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref st) = *lguard {
                if st.started_at.elapsed() > LEARN_TIMEOUT {
                    *lguard = None;
                } else {
                    let req = st.request.clone();
                    *lguard = None;
                    drop(lguard);

                    let mut cfg = self.store.get();
                    // Replace existing binding on same (channel, kind, number)
                    cfg.mappings.retain(|m| {
                        !(m.channel == parsed.channel
                            && m.kind == parsed.kind
                            && m.number == parsed.number)
                    });
                    let new_map = MidiMapping {
                        id: format!("map_{}", &Uuid::new_v4().simple().to_string()[..8]),
                        label: req.label.clone(),
                        channel: parsed.channel,
                        kind: parsed.kind,
                        number: parsed.number,
                        action: req.action,
                        track_index: req.track_index,
                        scene_index: req.scene_index,
                    };
                    cfg.mappings.insert(0, new_map.clone());
                    self.store.save(cfg);

                    let summary = format!(
                        "Learned Ch {} {:?} #{} -> {}",
                        parsed.channel, parsed.kind, parsed.number, req.label
                    );
                    self.push_activity(MidiActivityEvent {
                        direction: "in".into(),
                        channel: parsed.channel,
                        kind: parsed.kind,
                        number: parsed.number,
                        value: parsed.value,
                        summary,
                        ts: utc_now_iso(),
                    });
                    if let Some(ref cb) = *self.notify.read().unwrap_or_else(|e| e.into_inner()) {
                        cb("midi_learned", serde_json::to_value(&new_map).unwrap_or(Value::Null));
                    }
                    return;
                }
            }
        }

        // 2. Match against configured mappings
        let cfg = self.store.get();
        let matched = cfg.mappings.iter().find(|m| {
            m.channel == parsed.channel && m.kind == parsed.kind && m.number == parsed.number
        });

        let mut summary = format!(
            "Ch {} {:?} #{} = {}",
            parsed.channel, parsed.kind, parsed.number, parsed.value
        );

        if let Some(m) = matched {
            let norm = match parsed.kind {
                MidiMsgKind::PitchBend => (parsed.value as f64 / 16383.0).clamp(0.0, 1.0),
                _ => (parsed.value as f64 / 127.0).clamp(0.0, 1.0),
            };
            let dispatch_cmd = match m.action {
                MidiTargetAction::SetVolume => m.track_index.map(|ti| {
                    let db = percent_to_db(norm * 100.0);
                    MidiDispatch::SetVolume { track_index: ti, db }
                }),
                MidiTargetAction::SetMute => {
                    if parsed.kind == MidiMsgKind::Cc && parsed.value < 64 {
                        None
                    } else {
                        m.track_index.map(|ti| MidiDispatch::ToggleMute { track_index: ti })
                    }
                }
                MidiTargetAction::SetSolo => {
                    if parsed.kind == MidiMsgKind::Cc && parsed.value < 64 {
                        None
                    } else {
                        m.track_index.map(|ti| MidiDispatch::ToggleSolo { track_index: ti })
                    }
                }
                MidiTargetAction::SetPan => m.track_index.map(|ti| MidiDispatch::SetPan {
                    track_index: ti,
                    pan: (norm * 2.0 - 1.0).clamp(-1.0, 1.0),
                }),
                MidiTargetAction::FireScene => m.scene_index.map(|si| MidiDispatch::FireScene { scene_index: si }),
                MidiTargetAction::NextSong => Some(MidiDispatch::NextSong),
                MidiTargetAction::PlayStop => Some(MidiDispatch::PlayStop),
            };

            if let Some(cmd) = dispatch_cmd {
                summary = format!("{} ({summary})", m.label);
                if let Some(ref handler) = *self.dispatch.read().unwrap_or_else(|e| e.into_inner()) {
                    handler(cmd);
                }
            }
        }

        self.push_activity(MidiActivityEvent {
            direction: "in".into(),
            channel: parsed.channel,
            kind: parsed.kind,
            number: parsed.number,
            value: parsed.value,
            summary,
            ts: utc_now_iso(),
        });
    }

    pub fn send_volume_feedback(&self, track_index: usize, db: f64) {
        let cfg = self.store.get();
        if !cfg.mirror_output {
            return;
        }
        let Some(map) = cfg.mappings.iter().find(|m| {
            m.action == MidiTargetAction::SetVolume && m.track_index == Some(track_index)
        }) else {
            return;
        };
        let norm = (db_to_percent(db) as f64 / 100.0).clamp(0.0, 1.0);
        let bytes = encode_midi_feedback(map, norm, false);
        self.send_raw_output(&bytes, map.channel, map.kind, map.number, (norm * 127.0).round() as u16, &format!("Mirror {} fader -> {}%", track_index + 1, db_to_percent(db)));
    }

    pub fn send_mute_feedback(&self, track_index: usize, muted: bool) {
        let cfg = self.store.get();
        if !cfg.mirror_output {
            return;
        }
        let Some(map) = cfg.mappings.iter().find(|m| {
            m.action == MidiTargetAction::SetMute && m.track_index == Some(track_index)
        }) else {
            return;
        };
        let bytes = encode_midi_feedback(map, if muted { 1.0 } else { 0.0 }, muted);
        self.send_raw_output(&bytes, map.channel, map.kind, map.number, if muted { 127 } else { 0 }, &format!("Mirror {} mute={muted}", track_index + 1));
    }

    pub fn send_test_pulse(&self) -> Result<Value> {
        let mut conns = self.conns.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut out) = conns.output_conn else {
            return Err(NaveMixError::Validation(
                "Select and connect a MIDI Output port first.".into(),
            ));
        };
        // Safe CC 7 unity pulse on Ch 1 (100/127 ≈ 0 dB)
        out.send(&[0xB0, 7, 100])
            .map_err(|e| NaveMixError::Backend(format!("MIDI send failed: {e}")))?;
        let port = conns.output_name.clone().unwrap_or_default();
        drop(conns);
        self.push_activity(MidiActivityEvent {
            direction: "out".into(),
            channel: 1,
            kind: MidiMsgKind::Cc,
            number: 7,
            value: 100,
            summary: format!("Sent test CC #7 pulse to {port}"),
            ts: utc_now_iso(),
        });
        Ok(json!({ "ok": true, "message": format!("Sent safe test MIDI CC pulse to '{port}'.") }))
    }

    fn send_raw_output(
        &self,
        bytes: &[u8],
        channel: u8,
        kind: MidiMsgKind,
        number: u8,
        value: u16,
        summary: &str,
    ) {
        let sent = {
            let mut conns = self.conns.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref mut out) = conns.output_conn {
                out.send(bytes).is_ok()
            } else {
                false
            }
        };
        if sent {
            self.push_activity(MidiActivityEvent {
                direction: "out".into(),
                channel,
                kind,
                number,
                value,
                summary: summary.to_string(),
                ts: utc_now_iso(),
            });
        }
    }

    pub fn status_payload(&self) -> Value {
        let (inputs, outputs) = Self::list_ports();
        let cfg = self.store.get();
        let (in_connected, out_connected) = {
            let conns = self.conns.lock().unwrap_or_else(|e| e.into_inner());
            (conns.input_name.clone(), conns.output_name.clone())
        };
        let learning = {
            let mut lguard = self.learn.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref st) = *lguard {
                if st.started_at.elapsed() > LEARN_TIMEOUT {
                    *lguard = None;
                    None
                } else {
                    Some(st.request.clone())
                }
            } else {
                None
            }
        };
        let recent: Vec<MidiActivityEvent> = self
            .activity
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();

        json!({
            "available_inputs": inputs,
            "available_outputs": outputs,
            "connected_input": in_connected,
            "connected_output": out_connected,
            "profile": cfg.profile,
            "mirror_output": cfg.mirror_output,
            "mappings": cfg.mappings,
            "learning": learning,
            "activity": recent,
            "profiles": [
                { "id": "mackie_xtouch", "label": "Mackie Control / Behringer X-Touch", "subtitle": "14-bit PitchBend faders + Mute/Solo/Transport buttons" },
                { "id": "yamaha_midi", "label": "Yamaha USB-MIDI Console", "subtitle": "Channel CC #7 faders, CC mutes & Program Change scenes" },
                { "id": "allen_heath_midi", "label": "Allen & Heath USB-MIDI (Qu / SQ)", "subtitle": "Channel CC #7 faders, Note mutes & Program Change scenes" },
                { "id": "custom_cc", "label": "Generic MIDI Controller (CC 1–8)", "subtitle": "Standard CC 1–8 faders, CC 21–28 mutes (Akai, Novation, Stream Deck)" }
            ]
        })
    }

    pub fn update_config(
        self: &Arc<Self>,
        input_port: Option<Option<String>>,
        output_port: Option<Option<String>>,
        profile: Option<String>,
        mirror_output: Option<bool>,
        mappings: Option<Vec<MidiMapping>>,
        reset_profile_mappings: bool,
    ) -> Result<Value> {
        let mut cfg = self.store.get();
        if let Some(ip) = input_port {
            cfg.input_port = ip.filter(|s| !s.trim().is_empty());
        }
        if let Some(op) = output_port {
            cfg.output_port = op.filter(|s| !s.trim().is_empty());
        }
        if let Some(p) = profile {
            let changed = cfg.profile != p;
            cfg.profile = p;
            if changed || reset_profile_mappings {
                cfg.mappings = default_mappings_for_profile(&cfg.profile);
            }
        } else if reset_profile_mappings {
            cfg.mappings = default_mappings_for_profile(&cfg.profile);
        }
        if let Some(m) = mirror_output {
            cfg.mirror_output = m;
        }
        if let Some(maps) = mappings {
            cfg.mappings = maps;
        }
        self.store.save(cfg.clone());
        // Best-effort connect (return error if user explicitly chose a missing port)
        self.connect_ports(cfg.input_port.as_deref(), cfg.output_port.as_deref())?;
        Ok(self.status_payload())
    }
}
