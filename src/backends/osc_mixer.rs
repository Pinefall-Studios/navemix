//! Zero-dependency UDP OSC 1.0 driver for Behringer X32/M32, X-Air (XR18/MR18), Behringer WING, and Generic OSC consoles.

mod readback;
mod x32_eq;

use std::collections::BTreeMap;
use std::net::UdpSocket;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::backends::SessionBackend;
use crate::eq::{EqBandUpdate, default_flat_eq, merge_eq};
use crate::error::{NaveMixError, Result};
use crate::models::{
    EqFilterType, FolderKey, LiveMetersFrame, MasterState, MeterReading, MonitorMode, ReturnState,
    RoutingSide, SendLevel, SessionSnapshot, SongScene, TrackKind, TrackState, color_rgb, round_n,
};
use crate::parts::{classify_folder, folder_color};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OscConsoleKind {
    X32,
    XAir,
    Wing,
    Generic,
}

impl OscConsoleKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::X32 => "x32",
            Self::XAir => "xair",
            Self::Wing => "wing",
            Self::Generic => "osc_generic",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::X32 => "Behringer X32 / Midas M32",
            Self::XAir => "Behringer X-Air / Midas MR",
            Self::Wing => "Behringer WING",
            Self::Generic => "Generic OSC Console",
        }
    }

    pub fn default_port(&self) -> u16 {
        match self {
            Self::X32 => 10023,
            Self::XAir => 10024,
            Self::Wing => 2223,
            Self::Generic => 8000,
        }
    }

    pub fn info_address(&self) -> &'static str {
        match self {
            Self::X32 | Self::XAir => "/xinfo",
            Self::Wing => "/?",
            Self::Generic => "/info",
        }
    }
}

#[derive(Debug, Clone)]
pub enum OscArg {
    Int(i32),
    Float(f32),
    Str(String),
}

fn encode_osc_string(s: &str) -> Vec<u8> {
    let mut out = s.as_bytes().to_vec();
    out.push(0);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    out
}

pub fn encode_osc_message(address: &str, args: &[OscArg]) -> Vec<u8> {
    let mut out = encode_osc_string(address);
    let mut tags = String::from(",");
    let mut body = Vec::new();
    for a in args {
        match a {
            OscArg::Int(v) => {
                tags.push('i');
                body.extend_from_slice(&v.to_be_bytes());
            }
            OscArg::Float(v) => {
                tags.push('f');
                body.extend_from_slice(&v.to_be_bytes());
            }
            OscArg::Str(s) => {
                tags.push('s');
                body.extend_from_slice(&encode_osc_string(s));
            }
        }
    }
    out.extend_from_slice(&encode_osc_string(&tags));
    out.extend_from_slice(&body);
    out
}

/// Decode printable string tokens from an OSC response packet (e.g. `/xinfo` replies).
pub fn decode_osc_strings(pkt: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < pkt.len() {
        let Some(nul) = pkt[pos..].iter().position(|&b| b == 0) else {
            break;
        };
        if nul > 0
            && let Ok(s) = std::str::from_utf8(&pkt[pos..pos + nul])
            && s.chars().all(|c| !c.is_control())
        {
            out.push(s.to_string());
        }
        let step = (nul + 1).div_ceil(4) * 4;
        pos += step.max(4);
    }
    out
}

/// Ignore echoes, unrelated UDP traffic and empty OSC queries.
pub fn is_info_reply(address: &str, packet: &[u8]) -> bool {
    let parts = decode_osc_strings(packet);
    let Some(path) = parts.first() else { return false };
    let expected = match address {
        "/?" => path == "/?" || path == "/",
        "/xinfo" => path == "/xinfo" || path == "/info",
        _ => path == address,
    };
    expected && parts.get(1).is_some_and(|tags| tags.starts_with(',') && tags.len() > 1)
}

/// Behringer X32 / X-Air piecewise-linear fader law (-70..+10 dB -> 0.0..1.0).
pub fn db_to_x32_fader(db: f64) -> f32 {
    let v = if db <= -70.0 {
        0.0
    } else if db >= 10.0 {
        1.0
    } else if db >= -10.0 {
        0.5 + ((db + 10.0) / 20.0) * 0.5
    } else if db >= -30.0 {
        0.25 + ((db + 30.0) / 20.0) * 0.25
    } else if db >= -60.0 {
        (db + 70.0) / 160.0
    } else {
        (db + 90.0) / 480.0
    };
    v as f32
}

struct OscState {
    tracks: Vec<TrackState>,
    returns: Vec<ReturnState>,
    scenes: Vec<SongScene>,
    active_scene: Option<usize>,
    last_ping: Option<(Instant, bool, Option<String>)>,
}

pub struct X32OscBackend {
    kind: OscConsoleKind,
    host: String,
    port: u16,
    timeout: Duration,
    state: Mutex<OscState>,
    probe: Mutex<()>,
}

impl X32OscBackend {
    pub fn new(host: String, port: u16, channels: usize) -> Self {
        Self::with_kind(OscConsoleKind::X32, host, port, channels)
    }

    pub fn with_kind(kind: OscConsoleKind, host: String, port: u16, channels: usize) -> Self {
        let max_ch = match kind {
            OscConsoleKind::Wing => 40,
            OscConsoleKind::XAir => 18,
            _ => 32,
        };
        let count = channels.clamp(1, max_ch);
        let mut flat = default_flat_eq();
        if kind == OscConsoleKind::X32 {
            flat.bands.truncate(4);
        }
        let slate = color_rgb("slate").unwrap_or(0x737B87);
        let returns = vec![
            ReturnState {
                index: 0,
                letter: "A".into(),
                name: "FX1 Reverb".into(),
                color: "indigo".into(),
                volume_db: -6.0,
                pan: 0.0,
                mute: false,
                solo: false,
                output: RoutingSide { route_type: "Master".into(), channel: String::new() },
                devices: Vec::new(),
                eq: Some(flat.clone()),
                meter: MeterReading::default(),
            },
            ReturnState {
                index: 1,
                letter: "B".into(),
                name: "FX2 Delay".into(),
                color: "sky".into(),
                volume_db: -10.0,
                pan: 0.0,
                mute: false,
                solo: false,
                output: RoutingSide { route_type: "Master".into(), channel: String::new() },
                devices: Vec::new(),
                eq: Some(flat.clone()),
                meter: MeterReading::default(),
            },
        ];

        let tracks = (0..count)
            .map(|i| TrackState {
                index: i,
                name: format!("Ch {:02}", i + 1),
                kind: TrackKind::Audio,
                folder: FolderKey::Other,
                color: "slate".into(),
                color_rgb: slate,
                volume_db: -10.0,
                pan: 0.0,
                mute: false,
                solo: false,
                record_arm: false,
                monitoring: MonitorMode::In,
                input: RoutingSide {
                    route_type: "Ext. In".into(),
                    channel: (i + 1).to_string(),
                },
                output: RoutingSide {
                    route_type: "Master".into(),
                    channel: String::new(),
                },
                sends: vec![
                    SendLevel { return_index: 0, return_name: "FX1 Reverb".into(), level_db: -70.0 },
                    SendLevel { return_index: 1, return_name: "FX2 Delay".into(), level_db: -70.0 },
                ],
                devices: Vec::new(),
                eq: Some(flat.clone()),
                clips: Vec::new(),
                meter: MeterReading::default(),
                keeps_key: false,
                is_live_input: true,
            })
            .collect();

        let scenes = (0..4)
            .map(|i| SongScene {
                index: i,
                name: format!("Scene {:02}", i + 1),
                bpm: None,
                key: None,
                transpose: None,
                is_playing: i == 0,
                sections: Vec::new(),
            })
            .collect();

        Self {
            kind,
            host,
            port,
            timeout: Duration::from_millis(450),
            probe: Mutex::new(()),
            state: Mutex::new(OscState {
                tracks,
                returns,
                scenes,
                active_scene: Some(0),
                last_ping: None,
            }),
        }
    }

    fn send_osc(&self, address: &str, args: &[OscArg], expect_reply: bool) -> Result<Option<Vec<u8>>> {
        // UDP send succeeds even if the destination has disappeared.
        if !expect_reply && self.kind == OscConsoleKind::X32 && !self.cached_ping().0 {
            return Err(NaveMixError::BackendUnavailable(
                "X32 is offline. No change sent. Wait for reconnection and try again.".into(),
            ));
        }
        let pkt = encode_osc_message(address, args);
        let sock = UdpSocket::bind("0.0.0.0:0")
            .map_err(|e| NaveMixError::BackendUnavailable(format!("UDP bind failed: {e}")))?;
        sock.set_read_timeout(Some(self.timeout))?;
        sock.set_write_timeout(Some(self.timeout))?;
        let target = format!("{}:{}", self.host, self.port);
        sock.connect(&target)?;
        sock.send(&pkt).map_err(|e| {
            NaveMixError::BackendUnavailable(format!("OSC send to {target} failed: {e}"))
        })?;
        if expect_reply {
            let mut buf = [0u8; 2048];
            let n = sock.recv(&mut buf).map_err(|e| {
                NaveMixError::BackendUnavailable(format!(
                    "{} at {target} did not reply: {e}",
                    self.kind.display_name()
                ))
            })?;
            return Ok(Some(buf[..n].to_vec()));
        }
        Ok(None)
    }

    fn ch_prefix(&self, idx: usize) -> Result<String> {
        let len = self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks.len();
        if idx >= len {
            return Err(NaveMixError::Validation(format!(
                "Channel {} out of range (1..{len}).",
                idx + 1
            )));
        }
        Ok(match self.kind {
            OscConsoleKind::Wing => format!("/ch/{}", idx + 1),
            _ => format!("/ch/{:02}", idx + 1),
        })
    }

    fn strip_prefix(&self, idx: usize, is_return: bool) -> Result<String> {
        if !is_return {
            return self.ch_prefix(idx);
        }
        if idx >= self.state.lock().unwrap_or_else(|e| e.into_inner()).returns.len() {
            return Err(NaveMixError::Validation("FX return index out of range.".into()));
        }
        Ok(format!("/fxrtn/{:02}", idx + 1))
    }

    fn fader_path(&self, pref: &str) -> String {
        match self.kind {
            OscConsoleKind::Wing => format!("{pref}/fdr"),
            _ => format!("{pref}/mix/fader"),
        }
    }

    fn pan_path(&self, pref: &str) -> String {
        match self.kind {
            OscConsoleKind::Wing => format!("{pref}/pan"),
            _ => format!("{pref}/mix/pan"),
        }
    }

    fn cached_ping(&self) -> (bool, Option<String>) {
        // Only one caller probes and initializes the strips during a transition.
        let _probe = self.probe.lock().unwrap_or_else(|e| e.into_inner());
        let was_connected = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, ok, ref info)) = guard.last_ping
                && ts.elapsed() < Duration::from_secs(3)
            {
                return (ok, info.clone());
            }
            matches!(guard.last_ping, Some((_, true, _)))
        };
        let (ok, info) = match self.send_osc(self.kind.info_address(), &[], true) {
            Ok(Some(pkt)) if is_info_reply(self.kind.info_address(), &pkt) => {
                let strs = decode_osc_strings(&pkt);
                let label = strs
                    .into_iter()
                    .filter(|s| !s.starts_with('/') && !s.starts_with(','))
                    .collect::<Vec<_>>()
                    .join(" ");
                (true, if label.is_empty() { None } else { Some(label) })
            }
            _ => (false, None),
        };
        if ok && !was_connected && self.kind == OscConsoleKind::X32
            && let Err(error) = self.read_inputs()
        {
            tracing::warn!(%error, "Could not read X32 input values");
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.last_ping = Some((Instant::now(), ok, info.clone()));
        (ok, info)
    }
}

impl SessionBackend for X32OscBackend {
    fn name(&self) -> &'static str {
        self.kind.as_str()
    }

    fn ping(&self) -> bool {
        self.cached_ping().0
    }

    fn snapshot(&self) -> SessionSnapshot {
        let (connected, info) = self.cached_ping();
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ch_count = guard.tracks.len();
        SessionSnapshot {
            backend: self.kind.as_str().into(),
            connected,
            backend_error: if connected {
                None
            } else {
                Some(format!(
                    "{} not responding at {}:{} (check console IP & Ethernet connection)",
                    self.kind.display_name(),
                    self.host,
                    self.port
                ))
            },
            tempo: 72.0,
            time_sig_num: 4,
            time_sig_den: 4,
            is_playing: false,
            active_scene_index: guard.active_scene,
            tracks: guard.tracks.clone(),
            returns: guard.returns.clone(),
            master: MasterState::default(),
            scenes: guard.scenes.clone(),
            locators: Vec::new(),
            available_inputs: (1..=ch_count).map(|i| i.to_string()).collect(),
            available_outputs: vec![
                "Main LR".into(),
                "MixBus 1/2 (IEM)".into(),
                "MixBus 3/4 (IEM)".into(),
                "Matrix 1/2 (Stream)".into(),
            ],
            stock_devices: {
                let mut m = BTreeMap::new();
                if let Some(hw) = info {
                    m.insert("Console Hardware".into(), vec![hw]);
                }
                m
            },
        }
    }

    fn live_meters(&self) -> LiveMetersFrame {
        LiveMetersFrame::default()
    }

    fn reset_meters(&self) -> Result<()> {
        Ok(())
    }

    fn get_meters(&self) -> Result<Value> {
        Ok(json!({ "tracks": [] }))
    }

    fn create_track(&self, _name: &str, _kind: TrackKind) -> Result<Value> {
        Err(NaveMixError::Backend(format!(
            "{} channels are fixed in hardware; rename an existing channel instead.",
            self.kind.display_name()
        )))
    }

    fn create_return(&self, _name: &str) -> Result<Value> {
        Err(NaveMixError::Backend("Hardware FX returns are fixed on the mixer.".into()))
    }

    fn rename_track(&self, track_index: usize, new_name: &str, is_return: bool) -> Result<Value> {
        if is_return {
            return Err(NaveMixError::Validation("This control is unavailable on FX returns.".into()));
        }
        let pref = self.ch_prefix(track_index)?;
        let short: String = new_name.chars().take(12).collect();
        let addr = match self.kind {
            OscConsoleKind::Wing => format!("{pref}/name"),
            _ => format!("{pref}/config/name"),
        };
        self.send_osc(&addr, &[OscArg::Str(short.clone())], false)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let tr = &mut guard.tracks[track_index];
        let old = std::mem::replace(&mut tr.name, short.clone());
        tr.folder = classify_folder(&short);
        tr.color = folder_color(tr.folder).to_string();
        Ok(json!({ "index": track_index, "old_name": old, "name": short }))
    }

    fn delete_track(&self, _track_index: usize, _is_return: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Cannot delete a hardware mixer channel; mute it instead.".into()))
    }

    fn set_track_color(&self, track_index: usize, color_name: &str, is_return: bool) -> Result<Value> {
        if is_return {
            return Err(NaveMixError::Validation("This control is unavailable on FX returns.".into()));
        }
        let pref = self.ch_prefix(track_index)?;
        let code = match color_name {
            "coral" | "crimson" => 1,
            "sage" => 2,
            "gold" | "amber" => 3,
            "cobalt" | "sky" => 4,
            "plum" | "indigo" => 5,
            "teal" => 6,
            _ => 7,
        };
        let addr = match self.kind {
            OscConsoleKind::Wing => format!("{pref}/col"),
            _ => format!("{pref}/config/color"),
        };
        self.send_osc(&addr, &[OscArg::Int(code)], false)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].color = color_name.to_string();
        Ok(json!({ "index": track_index, "color": color_name }))
    }

    fn set_volume(&self, track_index: usize, db: f64, is_return: bool) -> Result<Value> {
        let clamped = round_n(db.clamp(-70.0, 10.0), 2);
        let pref = self.strip_prefix(track_index, is_return)?;
        if is_return {
            self.send_osc(&format!("{pref}/mix/fader"), &[OscArg::Float(db_to_x32_fader(clamped))], false)?;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).returns[track_index].volume_db = clamped;
            return Ok(json!({ "volume_db": clamped }));
        }
        let arg = match self.kind {
            OscConsoleKind::Wing => OscArg::Float(clamped as f32),
            _ => OscArg::Float(db_to_x32_fader(clamped)),
        };
        self.send_osc(&self.fader_path(&pref), &[arg], false)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].volume_db = clamped;
        Ok(json!({ "volume_db": clamped }))
    }

    fn set_pan(&self, track_index: usize, pan: f64, is_return: bool) -> Result<Value> {
        let pref = self.strip_prefix(track_index, is_return)?;
        let clamped = round_n(pan.clamp(-1.0, 1.0), 3);
        let arg = match self.kind {
            OscConsoleKind::Wing => OscArg::Float((clamped * 100.0) as f32),
            _ => OscArg::Float(((clamped + 1.0) * 0.5).clamp(0.0, 1.0) as f32),
        };
        self.send_osc(&self.pan_path(&pref), &[arg], false)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let target = if is_return { &mut state.returns[track_index].pan } else { &mut state.tracks[track_index].pan };
        *target = clamped;
        Ok(json!({ "pan": clamped }))
    }

    fn set_mute(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        let pref = self.strip_prefix(track_index, is_return)?;
        if is_return {
            self.send_osc(&format!("{pref}/mix/on"), &[OscArg::Int(if on { 0 } else { 1 })], false)?;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).returns[track_index].mute = on;
            return Ok(json!({ "mute": on }));
        }
        match self.kind {
            OscConsoleKind::Wing => {
                self.send_osc(&format!("{pref}/mute"), &[OscArg::Int(if on { 1 } else { 0 })], false)?;
            }
            _ => {
                // X32/X-Air /mix/on is inverted: 0 = muted, 1 = active
                self.send_osc(&format!("{pref}/mix/on"), &[OscArg::Int(if on { 0 } else { 1 })], false)?;
            }
        }
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].mute = on;
        Ok(json!({ "mute": on }))
    }

    fn set_solo(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        if is_return {
            return Err(NaveMixError::Validation("This control is unavailable on FX returns.".into()));
        }
        let _ = self.ch_prefix(track_index)?;
        let addr = match self.kind {
            OscConsoleKind::Wing => format!("/$ctl/solo/ch/{}", track_index + 1),
            _ => format!("/-stat/solosw/{:02}", track_index + 1),
        };
        self.send_osc(&addr, &[OscArg::Int(if on { 1 } else { 0 })], false)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].solo = on;
        Ok(json!({ "solo": on }))
    }

    fn set_send(&self, track_index: usize, return_index: usize, db: f64, is_return: bool) -> Result<Value> {
        if is_return {
            return Err(NaveMixError::Validation("This control is unavailable on FX returns.".into()));
        }
        let pref = self.ch_prefix(track_index)?;
        if self.kind == OscConsoleKind::X32 && return_index >= 16 {
            return Err(NaveMixError::Validation("X32 mix bus must be 1–16.".into()));
        }
        let bus = return_index + 1;
        let clamped = round_n(db.clamp(-70.0, 10.0), 2);
        match self.kind {
            OscConsoleKind::Wing => {
                self.send_osc(&format!("{pref}/send/{bus}/lvl"), &[OscArg::Float(clamped as f32)], false)?;
            }
            _ => {
                self.send_osc(&format!("{pref}/mix/{bus:02}/level"), &[OscArg::Float(db_to_x32_fader(clamped))], false)?;
            }
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = guard.tracks[track_index].sends.get_mut(return_index) {
            s.level_db = clamped;
        }
        Ok(json!({ "level_db": clamped }))
    }

    fn set_record_arm(&self, _track_index: usize, _on: bool) -> Result<Value> {
        Ok(json!({ "record_arm": false }))
    }

    fn set_monitoring(&self, _track_index: usize, _mode: MonitorMode) -> Result<Value> {
        Ok(json!({ "monitoring": "in" }))
    }

    fn set_input(&self, track_index: usize, input_type: &str, channel: &str) -> Result<Value> {
        let pref = self.ch_prefix(track_index)?;
        let src: i32 = channel.parse().unwrap_or(0);
        self.send_osc(&format!("{pref}/config/source"), &[OscArg::Int(src)], false)?;
        Ok(json!({ "input": { "type": input_type, "channel": channel } }))
    }

    fn set_output(&self, track_index: usize, output_type: &str, channel: &str, is_return: bool) -> Result<Value> {
        let pref = self.strip_prefix(track_index, is_return)?;
        let to_lr = if output_type == "Master" { 1 } else { 0 };
        let addr = match self.kind {
            OscConsoleKind::Wing => format!("{pref}/main/1/on"),
            _ => format!("{pref}/mix/st"),
        };
        self.send_osc(&addr, &[OscArg::Int(to_lr)], false)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let target = if is_return { &mut state.returns[track_index].output } else { &mut state.tracks[track_index].output };
        *target = RoutingSide {
            route_type: output_type.to_string(),
            channel: channel.to_string(),
        };
        Ok(json!({ "output": { "type": output_type, "channel": channel } }))
    }

    fn list_presets(&self, _device_name: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn load_device(&self, _track_index: usize, _device_name: &str, _preset: Option<&str>, _is_return: bool) -> Result<Value> {
        Err(NaveMixError::Backend(format!(
            "{} channels have built-in Gate, Dynamics, and PEQ.",
            self.kind.display_name()
        )))
    }

    fn remove_device(&self, _track_index: usize, _device_name: &str, _is_return: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Built-in hardware channel processing cannot be removed.".into()))
    }

    fn set_effect_macro(&self, _track_index: usize, _device_name: &str, _macro_name: &str, _value: Value, _is_return: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Effect macros are adjusted via hardware FX racks.".into()))
    }

    fn set_eq_band(
        &self,
        track_index: usize,
        band: u8,
        on: Option<bool>,
        filter_type: Option<EqFilterType>,
        freq_hz: Option<f64>,
        gain_db: Option<f64>,
        q: Option<f64>,
        is_return: bool,
    ) -> Result<Value> {
        let pref = self.strip_prefix(track_index, is_return)?;
        if self.kind == OscConsoleKind::X32 {
            let mut eq = {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if is_return { state.returns[track_index].eq.clone() } else { state.tracks[track_index].eq.clone() }
            }.unwrap_or_else(default_flat_eq);
            let update = EqBandUpdate { band, on, filter_type, freq_hz, gain_db, q };
            self.apply_x32_eq(&pref, &mut eq, update)?;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let target = if is_return { &mut state.returns[track_index].eq } else { &mut state.tracks[track_index].eq };
            *target = Some(eq);
            return Ok(json!({ "band": band, "gain_db": gain_db }));
        }
        if is_return {
            return Err(NaveMixError::Validation("FX return EQ unavailable on this desk.".into()));
        }
        if band == 1 && matches!(filter_type, Some(EqFilterType::LowCut | EqFilterType::LowCut48)) && let Some(hz) = freq_hz {
            self.send_osc(&format!("{pref}/preamp/hpon"), &[OscArg::Int(if on != Some(false) { 1 } else { 0 })], false)?;
            let norm = ((hz - 20.0) / 380.0).clamp(0.0, 1.0) as f32;
            self.send_osc(&format!("{pref}/preamp/hpf"), &[OscArg::Float(norm)], false)?;
        } else {
            let b = band.clamp(1, 4);
            self.send_osc(&format!("{pref}/eq/on"), &[OscArg::Int(1)], false)?;
            if let Some(g) = gain_db {
                let norm = ((g + 15.0) / 30.0).clamp(0.0, 1.0) as f32;
                self.send_osc(&format!("{pref}/eq/{b}/g"), &[OscArg::Float(norm)], false)?;
            }
            if let Some(hz) = freq_hz {
                let norm = ((hz.clamp(20.0, 20000.0) / 20.0).ln() / (1000.0_f64).ln()).clamp(0.0, 1.0) as f32;
                self.send_osc(&format!("{pref}/eq/{b}/f"), &[OscArg::Float(norm)], false)?;
            }
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let tr = &mut guard.tracks[track_index];
        tr.eq = Some(merge_eq(
            tr.eq.as_ref(),
            &[EqBandUpdate { band, on, filter_type, freq_hz, gain_db, q }],
            false,
        ));
        Ok(json!({ "band": band, "gain_db": gain_db }))
    }

    fn reset_eq(&self, track_index: usize, is_return: bool) -> Result<Value> {
        let pref = self.strip_prefix(track_index, is_return)?;
        let mut flat = default_flat_eq();
        if self.kind == OscConsoleKind::X32 {
            flat.bands.truncate(4);
            if !is_return {
                self.send_osc(&format!("{pref}/preamp/hpon"), &[OscArg::Int(0)], false)?;
            }
        }
        for b in 1..=4 {
            self.send_osc(&format!("{pref}/eq/{b}/g"), &[OscArg::Float(0.5)], false)?;
            if self.kind == OscConsoleKind::X32 {
                self.send_osc(&format!("{pref}/eq/{b}/type"), &[OscArg::Int(2)], false)?;
            }
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let target = if is_return { &mut state.returns[track_index].eq } else { &mut state.tracks[track_index].eq };
        *target = Some(flat);
        Ok(json!({ "reset": true }))
    }

    fn set_tempo(&self, _bpm: f64) -> Result<Value> {
        Err(NaveMixError::Backend("Hardware console does not host playback tempo.".into()))
    }

    fn play(&self) -> Result<Value> {
        Err(NaveMixError::Backend("Hardware console does not host multitrack playback.".into()))
    }

    fn stop(&self) -> Result<Value> {
        Ok(json!({ "is_playing": false }))
    }

    fn create_scene(&self, name: &str, _bpm: Option<f64>, _index: Option<usize>) -> Result<Value> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = guard.scenes.len();
        guard.scenes.push(SongScene {
            index: idx,
            name: name.to_string(),
            bpm: None,
            key: None,
            transpose: None,
            is_playing: false,
            sections: Vec::new(),
        });
        Ok(json!({ "index": idx, "name": name }))
    }

    fn move_scene(&self, _scene_index: usize, _to_index: usize) -> Result<Value> {
        Ok(json!({ "ok": true }))
    }

    fn update_scene(&self, scene_index: usize, name: Option<&str>, _bpm: Option<f64>, key: Option<&str>) -> Result<Value> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sc) = guard.scenes.get_mut(scene_index) {
            if let Some(n) = name { sc.name = n.to_string(); }
            if let Some(k) = key { sc.key = Some(k.to_string()); }
            return Ok(json!({ "index": scene_index, "name": sc.name }));
        }
        Err(NaveMixError::Validation("Scene index out of range.".into()))
    }

    fn delete_scene(&self, _scene_index: usize) -> Result<Value> {
        Err(NaveMixError::Backend("Hardware mixer scenes cannot be deleted over OSC.".into()))
    }

    fn fire_scene(&self, scene_index: usize) -> Result<Value> {
        self.send_osc("/-action/goscene", &[OscArg::Int(scene_index as i32)], false)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.active_scene = Some(scene_index);
        for sc in &mut guard.scenes {
            sc.is_playing = sc.index == scene_index;
        }
        let name = guard.scenes.get(scene_index).map(|s| s.name.clone()).unwrap_or_else(|| format!("Scene {}", scene_index + 1));
        Ok(json!({ "scene_index": scene_index, "name": name }))
    }

    fn next_scene(&self) -> Result<Value> {
        let next_idx = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let cur = guard.active_scene.unwrap_or(0);
            (cur + 1) % guard.scenes.len().max(1)
        };
        self.fire_scene(next_idx)
    }

    fn transpose_scene(&self, _scene_index: usize, _semitones: i32, _skip_tracks: Option<&[usize]>) -> Result<Value> {
        Err(NaveMixError::Backend("Transposing audio stems requires Ableton Live or Practice Rig.".into()))
    }

    fn import_audio(&self, _track_index: usize, _scene_index: usize, _file_path: &str, _name: Option<&str>, _gain_db: f64) -> Result<Value> {
        Err(NaveMixError::Backend("Importing audio stems requires Ableton Live or Practice Rig.".into()))
    }

    fn set_clip_gain(&self, _track_index: usize, _scene_index: usize, _db: f64) -> Result<Value> {
        Err(NaveMixError::Backend("Clip gain requires Ableton Live or Practice Rig.".into()))
    }

    fn set_clip_active(&self, _track_index: usize, _scene_index: usize, _on: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Clip toggles require Ableton Live or Practice Rig.".into()))
    }

    fn delete_clip(&self, _track_index: usize, _scene_index: usize) -> Result<Value> {
        Err(NaveMixError::Backend("Clip deletion requires Ableton Live or Practice Rig.".into()))
    }

    fn add_locator(&self, _time_beats: f64, _name: &str) -> Result<Value> {
        Err(NaveMixError::Backend("Locators require Ableton Live or Practice Rig.".into()))
    }

    fn jump_to_locator(&self, _locator_index: usize) -> Result<Value> {
        Err(NaveMixError::Backend("Locators require Ableton Live or Practice Rig.".into()))
    }

    fn undo(&self) -> Result<Value> {
        Err(NaveMixError::Backend("Hardware mixer undo is performed from the console's own Undo button.".into()))
    }
}
