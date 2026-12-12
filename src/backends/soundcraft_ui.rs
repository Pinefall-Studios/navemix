//! Soundcraft Ui12 / Ui16 / Ui24R control over WebSocket.

use std::collections::BTreeMap;
use tungstenite::{Message, WebSocket, client};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{SessionBackend, check_return, input_only};
use crate::eq::{EqBandUpdate, default_flat_eq, merge_eq};
use crate::error::{NaveMixError, Result};
use crate::models::{
    EqFilterType, EqState, FolderKey, LiveMetersFrame, MasterState, MeterReading, MonitorMode, ReturnState,
    RoutingSide, SendLevel, SessionSnapshot, SongScene, TrackKind, TrackState, color_rgb, round_n,
};
use crate::parts::{classify_folder, folder_color};

// Ui fader law, expressed as linear amplitude. Invert the monotone curve by bisection.
// Reference: soundcraft-ui-connection's FaderToDB and DBToFader.
pub fn db_to_soundcraft_ui(db: f64) -> f64 {
    if db <= -70.0 { return 0.0; }
    if db >= 10.0 { return 1.0; }
    let target = 10.0_f64.powf(db / 20.0);
    let (mut low, mut high) = (0.0_f64, 1.0);
    for _ in 0..32 {
        let x = (low + high) / 2.0;
        let exponent = x * (23.9084481964 + x * (-26.2387759821 + x * (12.1952496926 - 0.4878099877 * x)));
        let amplitude = 0.000267652951795 * exponent.exp()
            * if x < 0.055 { (28.5599332145 * x).sin() } else { 1.0 };
        if amplitude < target { low = x; } else { high = x; }
    }
    (low + high) / 2.0
}

fn ui_eq() -> EqState {
    let mut eq = default_flat_eq();
    eq.bands.truncate(4);
    for (band, freq) in eq.bands.iter_mut().zip([100.0, 350.0, 1000.0, 3800.0]) {
        band.filter_type = EqFilterType::Bell;
        band.freq_hz = freq;
    }
    eq
}

pub fn format_soundcraft_setd(key: &str, value: &str) -> String {
    format!("SETD^{key}^{value}\n")
}

struct UiState {
    tracks: Vec<TrackState>,
    returns: Vec<ReturnState>,
    scenes: Vec<SongScene>,
    active_scene: Option<usize>,
    last_ping: Option<(Instant, bool)>,
}

pub struct SoundcraftUiBackend {
    host: String,
    port: u16,
    timeout: Duration,
    state: Mutex<UiState>,
}

impl SoundcraftUiBackend {
    pub fn new(host: String, port: u16, channels: usize) -> Self {
        let count = channels.clamp(1, 24);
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
                eq: Some(ui_eq()),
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
                eq: Some(ui_eq()),
                meter: MeterReading::default(),
            },
        ];

        let tracks = (0..count)
            .map(|i| TrackState {
                index: i,
                name: format!("CH {}", i + 1),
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
                eq: Some(ui_eq()),
                clips: Vec::new(),
                meter: MeterReading::default(),
                keeps_key: false,
                is_live_input: true,
            })
            .collect();

        let scenes = vec![
            SongScene { index: 0, name: "Default".into(), bpm: None, key: None, transpose: None, is_playing: true, sections: Vec::new() },
            SongScene { index: 1, name: "Worship".into(), bpm: None, key: None, transpose: None, is_playing: false, sections: Vec::new() },
            SongScene { index: 2, name: "Sermon".into(), bpm: None, key: None, transpose: None, is_playing: false, sections: Vec::new() },
        ];

        Self {
            host,
            port,
            timeout: Duration::from_millis(500),
            state: Mutex::new(UiState {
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
            .ok_or_else(|| NaveMixError::BackendUnavailable(format!("Invalid Soundcraft Ui address {addr_str}")))
    }

    fn connect(&self) -> Result<WebSocket<TcpStream>> {
        let addr = self.resolve_addr()?;
        let stream = TcpStream::connect_timeout(&addr, self.timeout)
            .map_err(|e| NaveMixError::BackendUnavailable(format!("Soundcraft Ui at {addr}: {e}")))?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        let (mut socket, _) = client(format!("ws://{}:{}/", self.host, self.port), stream)
            .map_err(|e| NaveMixError::BackendUnavailable(format!("Ui WebSocket handshake failed: {e}")))?;
        // A Ui sends state on connection. An ordinary web server or unrelated
        // WebSocket must never qualify as a mixer or receive a control message.
        let deadline = Instant::now() + self.timeout;
        while Instant::now() < deadline {
            socket.get_ref().set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
            match socket.read() {
                Ok(Message::Text(frame)) => {
                    if let Some(body) = frame.strip_prefix("3:::")
                        && body.lines().any(|line| line.starts_with("SETD^") || line.starts_with("SETS^"))
                    {
                        return Ok(socket);
                    }
                }
                Err(_) | Ok(Message::Close(_)) => break,
                _ => {}
            }
        }
        Err(NaveMixError::BackendUnavailable("No Soundcraft Ui state received.".into()))
    }

    fn send_raw(&self, commands: &str) -> Result<()> {
        let mut socket = self.connect()?;
        for command in commands.lines() {
            socket.send(Message::text(format!("3:::{command}")))
                .map_err(|e| NaveMixError::BackendUnavailable(format!("Ui write failed: {e}")))?;
        }
        let _ = socket.close(None);
        Ok(())
    }

    fn strip(&self, index: usize, is_return: bool) -> Result<String> {
        if is_return {
            check_return(index)?;
            Ok(format!("f.{index}"))
        } else {
            self.ensure_channel(index)?;
            Ok(format!("i.{index}"))
        }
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
        let ok = self.connect().is_ok();
        self.state.lock().unwrap_or_else(|e| e.into_inner()).last_ping = Some((Instant::now(), ok));
        ok
    }

    fn ensure_channel(&self, idx: usize) -> Result<()> {
        let len = self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks.len();
        if idx >= len {
            return Err(NaveMixError::Validation(format!("Channel {} out of range.", idx.saturating_add(1))));
        }
        Ok(())
    }
}

impl SessionBackend for SoundcraftUiBackend {
    fn name(&self) -> &'static str { "soundcraft_ui" }
    fn ping(&self) -> bool { self.cached_ping() }

    fn snapshot(&self) -> SessionSnapshot {
        let connected = self.cached_ping();
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let n = guard.tracks.len();
        SessionSnapshot {
            backend: "soundcraft_ui".into(),
            connected,
            backend_error: if connected {
                None
            } else {
                Some(format!("Soundcraft Ui mixer not responding at {}:{}", self.host, self.port))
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
            available_outputs: Vec::new(),
            stock_devices: BTreeMap::new(),
        }
    }

    fn live_meters(&self) -> LiveMetersFrame { LiveMetersFrame::default() }
    fn reset_meters(&self) -> Result<()> { Ok(()) }
    fn get_meters(&self) -> Result<Value> { Ok(json!({ "tracks": [] })) }
    fn create_track(&self, _n: &str, _k: TrackKind) -> Result<Value> { Err(NaveMixError::Backend("Soundcraft Ui channels are fixed in hardware.".into())) }
    fn create_return(&self, _n: &str) -> Result<Value> { Err(NaveMixError::Backend("Soundcraft Ui FX returns are fixed.".into())) }

    fn rename_track(&self, track_index: usize, new_name: &str, is_return: bool) -> Result<Value> {
        input_only(is_return)?;
        self.ensure_channel(track_index)?;
        let clean: String = new_name.replace(['^', '\r', '\n'], " ").chars().take(12).collect();
        self.send_raw(&format!("SETS^i.{track_index}.name^{clean}\n"))?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let tr = &mut guard.tracks[track_index];
        let old = std::mem::replace(&mut tr.name, clean.clone());
        tr.folder = classify_folder(&clean);
        tr.color = folder_color(tr.folder).to_string();
        Ok(json!({ "index": track_index, "old_name": old, "name": clean }))
    }

    fn delete_track(&self, _t: usize, _r: bool) -> Result<Value> { Err(NaveMixError::Backend("Cannot delete a hardware channel.".into())) }
    fn set_track_color(&self, track_index: usize, color_name: &str, is_return: bool) -> Result<Value> {
        input_only(is_return)?;
        self.ensure_channel(track_index)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].color = color_name.to_string();
        Ok(json!({ "index": track_index, "color": color_name }))
    }

    fn set_volume(&self, track_index: usize, db: f64, is_return: bool) -> Result<Value> {
        let clamped = round_n(db.clamp(-70.0, 10.0), 2);
        let norm = db_to_soundcraft_ui(clamped);
        let key = format!("{}.mix", self.strip(track_index, is_return)?);
        self.send_raw(&format_soundcraft_setd(&key, &format!("{norm:.4}")))?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_return {
            if let Some(r) = guard.returns.get_mut(track_index) { r.volume_db = clamped; }
        } else {
            guard.tracks[track_index].volume_db = clamped;
        }
        Ok(json!({ "volume_db": clamped }))
    }

    fn set_pan(&self, track_index: usize, pan: f64, is_return: bool) -> Result<Value> {
        let key = format!("{}.pan", self.strip(track_index, is_return)?);
        let clamped = round_n(pan.clamp(-1.0, 1.0), 3);
        let norm = (clamped + 1.0) * 0.5;
        self.send_raw(&format_soundcraft_setd(&key, &format!("{norm:.4}")))?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_return { state.returns[track_index].pan = clamped; } else { state.tracks[track_index].pan = clamped; }
        Ok(json!({ "pan": clamped }))
    }

    fn set_mute(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        let key = format!("{}.mute", self.strip(track_index, is_return)?);
        self.send_raw(&format_soundcraft_setd(&key, if on { "1" } else { "0" }))?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_return {
            if let Some(r) = guard.returns.get_mut(track_index) { r.mute = on; }
        } else {
            guard.tracks[track_index].mute = on;
        }
        Ok(json!({ "mute": on }))
    }

    fn set_solo(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        let key = format!("{}.solo", self.strip(track_index, is_return)?);
        self.send_raw(&format_soundcraft_setd(&key, if on { "1" } else { "0" }))?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_return { state.returns[track_index].solo = on; } else { state.tracks[track_index].solo = on; }
        Ok(json!({ "solo": on }))
    }

    fn set_send(&self, track_index: usize, return_index: usize, db: f64, is_return: bool) -> Result<Value> {
        check_return(return_index)?;
        input_only(is_return)?;
        self.ensure_channel(track_index)?;
        let clamped = round_n(db.clamp(-70.0, 10.0), 2);
        let norm = db_to_soundcraft_ui(clamped);
        self.send_raw(&format_soundcraft_setd(&format!("i.{track_index}.fx.{return_index}.value"), &format!("{norm:.4}")))?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = guard.tracks[track_index].sends.get_mut(return_index) { s.level_db = clamped; }
        Ok(json!({ "level_db": clamped }))
    }

    fn set_record_arm(&self, _t: usize, _o: bool) -> Result<Value> { Ok(json!({ "record_arm": false })) }
    fn set_monitoring(&self, _t: usize, _m: MonitorMode) -> Result<Value> { Ok(json!({ "monitoring": "in" })) }
    fn set_input(&self, _t: usize, it: &str, ch: &str) -> Result<Value> { Ok(json!({ "input": { "type": it, "channel": ch } })) }
    fn set_output(&self, _: usize, _: &str, _: &str, _: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Set main and monitor routing on the desk.".into()))
    }

    fn list_presets(&self, _d: &str) -> Result<Vec<String>> { Ok(Vec::new()) }
    fn load_device(&self, _t: usize, _d: &str, _p: Option<&str>, _r: bool) -> Result<Value> { Err(NaveMixError::Backend("Soundcraft Ui has built-in dbx/Lexicon processing.".into())) }
    fn remove_device(&self, _t: usize, _d: &str, _r: bool) -> Result<Value> { Err(NaveMixError::Backend("Built-in channel processing cannot be removed.".into())) }
    fn set_effect_macro(&self, _t: usize, _d: &str, _m: &str, _v: Value, _r: bool) -> Result<Value> { Err(NaveMixError::Backend("Adjust Lexicon FX directly on the Soundcraft desk.".into())) }

    fn set_eq_band(&self, track_index: usize, band: u8, on: Option<bool>, filter_type: Option<EqFilterType>, freq_hz: Option<f64>, gain_db: Option<f64>, q: Option<f64>, is_return: bool) -> Result<Value> {
        let strip = self.strip(track_index, is_return)?;
        if !(1..=4).contains(&band) || !matches!(filter_type, None | Some(EqFilterType::Bell)) {
            return Err(NaveMixError::Validation("Ui EQ supports bell bands 1–4.".into()));
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let eq = if is_return { &mut state.returns[track_index].eq } else { &mut state.tracks[track_index].eq };
        let patch = EqBandUpdate { band, on: Some(on.unwrap_or(true)), filter_type, freq_hz, gain_db, q };
        let mut next = merge_eq(eq.as_ref(), &[patch], false);
        next.bands.truncate(4);
        let b = &next.bands[band as usize - 1];
        let mut commands = String::new();
        let mut param = |key: &str, value: f64| {
            commands.push_str(&format!("SETD^{strip}.eq.b{band}.{key}^{value:.8}\n"));
        };
        if freq_hz.is_some() { param("freq", (b.freq_hz / 20.0).ln() / 1102.5_f64.ln()); }
        if q.is_some() { param("q", (b.q / 0.05).ln() / 300.0_f64.ln()); }
        // Bypass a single bell by setting its gain to unity. Keep its setting
        // locally for re-enable, and leave unrelated desk parameters alone.
        if gain_db.is_some() || on == Some(false) || (on == Some(true) && freq_hz.is_none() && q.is_none()) {
            param("gain", if b.on { (b.gain_db + 20.0) / 40.0 } else { 0.5 });
        }
        if commands.is_empty() {
            return Err(NaveMixError::Validation("Choose a Ui EQ parameter.".into()));
        }
        self.send_raw(&commands)?;
        *eq = Some(next);
        Ok(json!({ "band": band, "gain_db": gain_db }))
    }

    fn reset_eq(&self, track_index: usize, is_return: bool) -> Result<Value> {
        let strip = self.strip(track_index, is_return)?;
        let commands: String = (1..=4).map(|b| format!("SETD^{strip}.eq.b{b}.gain^0.5\n")).collect();
        self.send_raw(&commands)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let eq = if is_return { &mut state.returns[track_index].eq } else { &mut state.tracks[track_index].eq };
        *eq = Some(ui_eq());
        Ok(json!({ "reset": true }))
    }

    fn set_tempo(&self, _b: f64) -> Result<Value> { Err(NaveMixError::Backend("Console does not host playback tempo.".into())) }
    fn play(&self) -> Result<Value> { Err(NaveMixError::Backend("Console does not host multitrack playback.".into())) }
    fn stop(&self) -> Result<Value> { Ok(json!({ "is_playing": false })) }
    fn create_scene(&self, name: &str, _b: Option<f64>, _i: Option<usize>) -> Result<Value> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = guard.scenes.len();
        guard.scenes.push(SongScene { index: idx, name: name.into(), bpm: None, key: None, transpose: None, is_playing: false, sections: Vec::new() });
        Ok(json!({ "index": idx, "name": name }))
    }
    fn move_scene(&self, _a: usize, _b: usize) -> Result<Value> { Ok(json!({ "ok": true })) }
    fn update_scene(&self, scene_index: usize, name: Option<&str>, _b: Option<f64>, key: Option<&str>) -> Result<Value> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sc) = guard.scenes.get_mut(scene_index) {
            if let Some(n) = name { sc.name = n.into(); }
            if let Some(k) = key { sc.key = Some(k.into()); }
            return Ok(json!({ "index": scene_index, "name": sc.name }));
        }
        Err(NaveMixError::Validation("Scene index out of range.".into()))
    }
    fn delete_scene(&self, _s: usize) -> Result<Value> { Err(NaveMixError::Backend("Snapshots are managed on the Soundcraft Ui.".into())) }
    fn fire_scene(&self, scene_index: usize) -> Result<Value> {
        if scene_index >= self.state.lock().unwrap_or_else(|e| e.into_inner()).scenes.len() {
            return Err(NaveMixError::Validation("Scene index out of range.".into()));
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let name = guard.scenes.get(scene_index).map(|s| s.name.clone()).unwrap_or_else(|| "Default".into());
        if name.contains(['^', '\r', '\n']) {
            return Err(NaveMixError::Validation("Invalid snapshot name.".into()));
        }
        self.send_raw(&format!("LOADSNAPSHOT^Default^{name}\n"))?;
        guard.active_scene = Some(scene_index);
        for sc in &mut guard.scenes { sc.is_playing = sc.index == scene_index; }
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
    fn undo(&self) -> Result<Value> { Err(NaveMixError::Backend("Use the Soundcraft Ui snapshot restore.".into())) }
}
