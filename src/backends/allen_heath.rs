//! Official Allen & Heath MIDI-over-TCP driver for SQ (51325), Qu (51325), Avantis (51326), and dLive (51325).

use std::collections::BTreeMap;
use std::io::Write;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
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
pub enum AllenHeathFamily {
    Sq,
    Qu,
    Avantis,
}

impl AllenHeathFamily {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sq => "ah_sq",
            Self::Qu => "ah_qu",
            Self::Avantis => "ah_avantis",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Sq => "Allen & Heath SQ",
            Self::Qu => "Allen & Heath Qu",
            Self::Avantis => "Allen & Heath Avantis / dLive",
        }
    }

    pub fn default_port(&self) -> u16 {
        match self {
            Self::Avantis => 51326,
            Self::Sq | Self::Qu => 51325,
        }
    }
}

/// Encode Allen & Heath SQ/Avantis 14-bit NRPN fader level message (12 bytes).
pub fn encode_ah_fader_nrpn(midi_ch: u8, param_msb: u8, param_lsb: u8, value_14bit: u16) -> Vec<u8> {
    let ch = midi_ch & 0x0F;
    let status = 0xB0 | ch;
    let val_msb = ((value_14bit >> 7) & 0x7F) as u8;
    let val_lsb = (value_14bit & 0x7F) as u8;
    vec![
        status, 0x63, param_msb & 0x7F,
        status, 0x62, param_lsb & 0x7F,
        status, 0x06, val_msb,
        status, 0x26, val_lsb,
    ]
}

/// Encode Allen & Heath channel mute Note On + Note Off (6 bytes).
pub fn encode_ah_mute(midi_ch: u8, channel_index: u8, mute: bool) -> Vec<u8> {
    let ch = midi_ch & 0x0F;
    let vel = if mute { 0x7F } else { 0x3F };
    vec![0x90 | ch, channel_index & 0x7F, vel, 0x80 | ch, channel_index & 0x7F, 0x00]
}

/// Map -70..+10 dB onto 14-bit MIDI NRPN fader travel (0..16383, unity 0 dB ≈ 12288).
pub fn db_to_ah_14bit(db: f64) -> u16 {
    if db <= -69.5 {
        0
    } else if db >= 10.0 {
        16383
    } else if db >= 0.0 {
        (12288.0 + (db / 10.0) * 4095.0).round() as u16
    } else {
        (((db + 70.0) / 70.0) * 12288.0).round().clamp(0.0, 12288.0) as u16
    }
}

struct AhState {
    tracks: Vec<TrackState>,
    returns: Vec<ReturnState>,
    scenes: Vec<SongScene>,
    active_scene: Option<usize>,
    last_ping: Option<(Instant, bool)>,
}

pub struct AllenHeathBackend {
    family: AllenHeathFamily,
    host: String,
    port: u16,
    midi_channel: u8,
    timeout: Duration,
    state: Mutex<AhState>,
}

impl AllenHeathBackend {
    pub fn new(family: AllenHeathFamily, host: String, port: u16, channels: usize) -> Self {
        let count = channels.clamp(1, 48);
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
                eq: Some(default_flat_eq()),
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
                eq: Some(default_flat_eq()),
                meter: MeterReading::default(),
            },
        ];

        let tracks = (0..count)
            .map(|i| TrackState {
                index: i,
                name: format!("IP {}", i + 1),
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
                input: RoutingSide { route_type: "Ext. In".into(), channel: (i + 1).to_string() },
                output: RoutingSide { route_type: "Master".into(), channel: String::new() },
                sends: vec![
                    SendLevel { return_index: 0, return_name: "FX1 Reverb".into(), level_db: -70.0 },
                    SendLevel { return_index: 1, return_name: "FX2 Delay".into(), level_db: -70.0 },
                ],
                devices: Vec::new(),
                eq: Some(default_flat_eq()),
                clips: Vec::new(),
                meter: MeterReading::default(),
                keeps_key: false,
                is_live_input: true,
            })
            .collect();

        let scenes = (0..4)
            .map(|i| SongScene {
                index: i,
                name: format!("Scene {}", i + 1),
                bpm: None,
                key: None,
                transpose: None,
                is_playing: i == 0,
                sections: Vec::new(),
            })
            .collect();

        Self {
            family,
            host,
            port,
            midi_channel: 0,
            timeout: Duration::from_millis(500),
            state: Mutex::new(AhState {
                tracks,
                returns,
                scenes,
                active_scene: Some(0),
                last_ping: None,
            }),
        }
    }

    fn resolve_addr(&self) -> Result<SocketAddr> {
        let addr_str = format!("{}:{}", self.host, self.port);
        addr_str
            .to_socket_addrs()
            .ok()
            .and_then(|mut it| it.next())
            .ok_or_else(|| NaveMixError::BackendUnavailable(format!("Invalid Allen & Heath address {addr_str}")))
    }

    fn send_midi_tcp(&self, bytes: &[u8]) -> Result<()> {
        let addr = self.resolve_addr()?;
        let mut stream = TcpStream::connect_timeout(&addr, self.timeout).map_err(|e| {
            NaveMixError::BackendUnavailable(format!(
                "{} not reachable at {}:{} ({e})",
                self.family.display_name(),
                self.host,
                self.port
            ))
        })?;
        stream.set_write_timeout(Some(self.timeout))?;
        stream.write_all(bytes)?;
        stream.flush()?;
        Ok(())
    }

    fn cached_ping(&self) -> bool {
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, ok)) = guard.last_ping
                && ts.elapsed() < Duration::from_secs(3)
            {
                return ok;
            }
        }
        let ok = self
            .resolve_addr()
            .ok()
            .and_then(|a| TcpStream::connect_timeout(&a, self.timeout).ok())
            .is_some();
        self.state.lock().unwrap_or_else(|e| e.into_inner()).last_ping = Some((Instant::now(), ok));
        ok
    }

    fn ensure_channel(&self, idx: usize) -> Result<()> {
        let len = self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks.len();
        if idx >= len {
            return Err(NaveMixError::Validation(format!(
                "Channel {} out of range (1..{len}).",
                idx + 1
            )));
        }
        Ok(())
    }
}

impl SessionBackend for AllenHeathBackend {
    fn name(&self) -> &'static str {
        self.family.as_str()
    }

    fn ping(&self) -> bool {
        self.cached_ping()
    }

    fn snapshot(&self) -> SessionSnapshot {
        let connected = self.cached_ping();
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let n = guard.tracks.len();
        SessionSnapshot {
            backend: self.family.as_str().into(),
            connected,
            backend_error: if connected {
                None
            } else {
                Some(format!(
                    "{} TCP MIDI port {}:{} not reachable",
                    self.family.display_name(),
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
            available_inputs: (1..=n).map(|i| i.to_string()).collect(),
            available_outputs: vec!["LR Main".into(), "Aux 1/2 (IEM)".into(), "Aux 3/4 (IEM)".into(), "Matrix 1/2 (Stream)".into()],
            stock_devices: BTreeMap::new(),
        }
    }

    fn live_meters(&self) -> LiveMetersFrame {
        LiveMetersFrame::default()
    }
    fn reset_meters(&self) -> Result<()> { Ok(()) }
    fn get_meters(&self) -> Result<Value> { Ok(json!({ "tracks": [] })) }

    fn create_track(&self, _n: &str, _k: TrackKind) -> Result<Value> {
        Err(NaveMixError::Backend("Allen & Heath input channels are fixed in hardware.".into()))
    }
    fn create_return(&self, _n: &str) -> Result<Value> {
        Err(NaveMixError::Backend("Allen & Heath FX returns are fixed in hardware.".into()))
    }

    fn rename_track(&self, track_index: usize, new_name: &str, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let short: String = new_name.chars().take(12).collect();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let tr = &mut guard.tracks[track_index];
        let old = std::mem::replace(&mut tr.name, short.clone());
        tr.folder = classify_folder(&short);
        tr.color = folder_color(tr.folder).to_string();
        Ok(json!({ "index": track_index, "old_name": old, "name": short }))
    }

    fn delete_track(&self, _t: usize, _r: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Cannot delete a hardware input channel; mute it instead.".into()))
    }

    fn set_track_color(&self, track_index: usize, color_name: &str, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].color = color_name.to_string();
        Ok(json!({ "index": track_index, "color": color_name }))
    }

    fn set_volume(&self, track_index: usize, db: f64, is_return: bool) -> Result<Value> {
        let clamped = round_n(db.clamp(-70.0, 10.0), 2);
        let val14 = db_to_ah_14bit(clamped);
        let (msb, lsb) = match self.family {
            AllenHeathFamily::Qu => (track_index as u8, 0x17),
            AllenHeathFamily::Sq | AllenHeathFamily::Avantis => {
                if is_return {
                    (0x4F, track_index as u8)
                } else {
                    (0x40, track_index as u8)
                }
            }
        };
        let pkt = encode_ah_fader_nrpn(self.midi_channel, msb, lsb, val14);
        self.send_midi_tcp(&pkt)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_return {
            if let Some(r) = guard.returns.get_mut(track_index) {
                r.volume_db = clamped;
            }
        } else {
            guard.tracks[track_index].volume_db = clamped;
        }
        Ok(json!({ "volume_db": clamped }))
    }

    fn set_pan(&self, track_index: usize, pan: f64, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let clamped = round_n(pan.clamp(-1.0, 1.0), 3);
        let val14 = (((clamped + 1.0) * 0.5) * 16383.0).round() as u16;
        let pkt = encode_ah_fader_nrpn(self.midi_channel, 0x50, track_index as u8, val14);
        self.send_midi_tcp(&pkt)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].pan = clamped;
        Ok(json!({ "pan": clamped }))
    }

    fn set_mute(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        if !is_return {
            self.ensure_channel(track_index)?;
        }
        let note = if is_return { 0x60 + track_index as u8 } else { track_index as u8 };
        let pkt = encode_ah_mute(self.midi_channel, note, on);
        self.send_midi_tcp(&pkt)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_return {
            if let Some(r) = guard.returns.get_mut(track_index) { r.mute = on; }
        } else {
            guard.tracks[track_index].mute = on;
        }
        Ok(json!({ "mute": on }))
    }

    fn set_solo(&self, track_index: usize, on: bool, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].solo = on;
        Ok(json!({ "solo": on }))
    }

    fn set_send(&self, track_index: usize, return_index: usize, db: f64, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let clamped = round_n(db.clamp(-70.0, 10.0), 2);
        let pkt = encode_ah_fader_nrpn(
            self.midi_channel,
            0x41 + (return_index as u8).min(11),
            track_index as u8,
            db_to_ah_14bit(clamped),
        );
        self.send_midi_tcp(&pkt)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = guard.tracks[track_index].sends.get_mut(return_index) {
            s.level_db = clamped;
        }
        Ok(json!({ "level_db": clamped }))
    }

    fn set_record_arm(&self, _t: usize, _o: bool) -> Result<Value> { Ok(json!({ "record_arm": false })) }
    fn set_monitoring(&self, _t: usize, _m: MonitorMode) -> Result<Value> { Ok(json!({ "monitoring": "in" })) }
    fn set_input(&self, _t: usize, it: &str, ch: &str) -> Result<Value> { Ok(json!({ "input": { "type": it, "channel": ch } })) }
    fn set_output(&self, track_index: usize, ot: &str, ch: &str, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].output = RoutingSide {
            route_type: ot.to_string(),
            channel: ch.to_string(),
        };
        Ok(json!({ "output": { "type": ot, "channel": ch } }))
    }

    fn list_presets(&self, _d: &str) -> Result<Vec<String>> { Ok(Vec::new()) }
    fn load_device(&self, _t: usize, _d: &str, _p: Option<&str>, _r: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Allen & Heath channels include built-in PEQ, Gate, and Compressor.".into()))
    }
    fn remove_device(&self, _t: usize, _d: &str, _r: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Built-in channel processing cannot be removed.".into()))
    }
    fn set_effect_macro(&self, _t: usize, _d: &str, _m: &str, _v: Value, _r: bool) -> Result<Value> {
        Err(NaveMixError::Backend("FX rack macros are adjusted directly on the console.".into()))
    }

    fn set_eq_band(&self, track_index: usize, band: u8, on: Option<bool>, filter_type: Option<EqFilterType>, freq_hz: Option<f64>, gain_db: Option<f64>, q: Option<f64>, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let tr = &mut guard.tracks[track_index];
        tr.eq = Some(merge_eq(tr.eq.as_ref(), &[EqBandUpdate { band, on, filter_type, freq_hz, gain_db, q }], false));
        Ok(json!({ "band": band, "gain_db": gain_db }))
    }

    fn reset_eq(&self, track_index: usize, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].eq = Some(default_flat_eq());
        Ok(json!({ "reset": true }))
    }

    fn set_tempo(&self, _b: f64) -> Result<Value> { Err(NaveMixError::Backend("Console does not host playback tempo.".into())) }
    fn play(&self) -> Result<Value> { Err(NaveMixError::Backend("Console does not host multitrack playback.".into())) }
    fn stop(&self) -> Result<Value> { Ok(json!({ "is_playing": false })) }

    fn create_scene(&self, name: &str, _b: Option<f64>, _i: Option<usize>) -> Result<Value> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = guard.scenes.len();
        guard.scenes.push(SongScene { index: idx, name: name.to_string(), bpm: None, key: None, transpose: None, is_playing: false, sections: Vec::new() });
        Ok(json!({ "index": idx, "name": name }))
    }
    fn move_scene(&self, _a: usize, _b: usize) -> Result<Value> { Ok(json!({ "ok": true })) }
    fn update_scene(&self, scene_index: usize, name: Option<&str>, _b: Option<f64>, key: Option<&str>) -> Result<Value> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sc) = guard.scenes.get_mut(scene_index) {
            if let Some(n) = name { sc.name = n.to_string(); }
            if let Some(k) = key { sc.key = Some(k.to_string()); }
            return Ok(json!({ "index": scene_index, "name": sc.name }));
        }
        Err(NaveMixError::Validation("Scene index out of range.".into()))
    }
    fn delete_scene(&self, _s: usize) -> Result<Value> { Err(NaveMixError::Backend("Scenes are managed on the console.".into())) }

    fn fire_scene(&self, scene_index: usize) -> Result<Value> {
        let bank = (scene_index / 128) as u8;
        let prog = (scene_index % 128) as u8;
        let ch = self.midi_channel & 0x0F;
        let _ = self.send_midi_tcp(&[0xB0 | ch, 0x00, bank, 0xC0 | ch, prog]);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.active_scene = Some(scene_index);
        for sc in &mut guard.scenes { sc.is_playing = sc.index == scene_index; }
        let name = guard.scenes.get(scene_index).map(|s| s.name.clone()).unwrap_or_else(|| format!("Scene {}", scene_index + 1));
        Ok(json!({ "scene_index": scene_index, "name": name }))
    }

    fn next_scene(&self) -> Result<Value> {
        let next = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (guard.active_scene.unwrap_or(0) + 1) % guard.scenes.len().max(1)
        };
        self.fire_scene(next)
    }

    fn transpose_scene(&self, _s: usize, _st: i32, _sk: Option<&[usize]>) -> Result<Value> { Err(NaveMixError::Backend("Transposing stems requires Ableton Live or Practice Rig.".into())) }
    fn import_audio(&self, _t: usize, _s: usize, _f: &str, _n: Option<&str>, _g: f64) -> Result<Value> { Err(NaveMixError::Backend("Importing stems requires Ableton Live or Practice Rig.".into())) }
    fn set_clip_gain(&self, _t: usize, _s: usize, _d: f64) -> Result<Value> { Err(NaveMixError::Backend("Clip gain requires Ableton Live or Practice Rig.".into())) }
    fn set_clip_active(&self, _t: usize, _s: usize, _o: bool) -> Result<Value> { Err(NaveMixError::Backend("Clip toggles require Ableton Live or Practice Rig.".into())) }
    fn delete_clip(&self, _t: usize, _s: usize) -> Result<Value> { Err(NaveMixError::Backend("Clip deletion requires Ableton Live or Practice Rig.".into())) }
    fn add_locator(&self, _tb: f64, _n: &str) -> Result<Value> { Err(NaveMixError::Backend("Locators require Ableton Live or Practice Rig.".into())) }
    fn jump_to_locator(&self, _l: usize) -> Result<Value> { Err(NaveMixError::Backend("Locators require Ableton Live or Practice Rig.".into())) }
    fn undo(&self) -> Result<Value> { Err(NaveMixError::Backend("Use the console's hardware Undo button.".into())) }
}
