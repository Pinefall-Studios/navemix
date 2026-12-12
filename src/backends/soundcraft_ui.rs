//! Official Soundcraft Ui12 / Ui16 / Ui24R network control driver (TCP/HTTP plain-text SETD protocol).

use std::collections::BTreeMap;
use std::io::Write;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::backends::SessionBackend;
use crate::eq::{EqBandUpdate, default_flat_eq, merge_eq};
use crate::error::{NaveMixError, Result};
use crate::models::{
    EqFilterType, FolderKey, LiveMetersFrame, MasterState, MeterReading, MonitorMode, ReturnState,
    RoutingSide, SendLevel, SessionSnapshot, SongScene, TrackKind, TrackState, color_rgb, round_n,
};
use crate::parts::{classify_folder, folder_color};

/// Map -70..+10 dB onto Soundcraft Ui normalized fader scale (0.0..1.0, unity 0 dB ≈ 0.7647).
pub fn db_to_soundcraft_ui(db: f64) -> f64 {
    if db <= -69.5 {
        0.0
    } else if db >= 10.0 {
        1.0
    } else if db >= 0.0 {
        0.7647 + (db / 10.0) * (1.0 - 0.7647)
    } else {
        (((db + 70.0) / 70.0) * 0.7647).clamp(0.0, 0.7647)
    }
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
                eq: Some(default_flat_eq()),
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

    fn send_raw(&self, command: &str) -> Result<()> {
        let addr = self.resolve_addr()?;
        let mut stream = TcpStream::connect_timeout(&addr, self.timeout).map_err(|e| {
            NaveMixError::BackendUnavailable(format!(
                "Soundcraft Ui not reachable at {}:{} ({e})",
                self.host, self.port
            ))
        })?;
        stream.set_write_timeout(Some(self.timeout))?;
        let req = format!(
            "GET /raw HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n{command}",
            self.host
        );
        stream.write_all(req.as_bytes())?;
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
            return Err(NaveMixError::Validation(format!("Channel {} out of range.", idx + 1)));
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
            available_outputs: vec!["Master LR".into(), "Aux 1/2 (IEM)".into(), "Aux 3/4 (IEM)".into()],
            stock_devices: BTreeMap::new(),
        }
    }

    fn live_meters(&self) -> LiveMetersFrame { LiveMetersFrame::default() }
    fn reset_meters(&self) -> Result<()> { Ok(()) }
    fn get_meters(&self) -> Result<Value> { Ok(json!({ "tracks": [] })) }
    fn create_track(&self, _n: &str, _k: TrackKind) -> Result<Value> { Err(NaveMixError::Backend("Soundcraft Ui channels are fixed in hardware.".into())) }
    fn create_return(&self, _n: &str) -> Result<Value> { Err(NaveMixError::Backend("Soundcraft Ui FX returns are fixed.".into())) }

    fn rename_track(&self, track_index: usize, new_name: &str, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let clean: String = new_name.replace('^', " ").chars().take(12).collect();
        self.send_raw(&format!("SETS^i.{track_index}.name^{clean}\n"))?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let tr = &mut guard.tracks[track_index];
        let old = std::mem::replace(&mut tr.name, clean.clone());
        tr.folder = classify_folder(&clean);
        tr.color = folder_color(tr.folder).to_string();
        Ok(json!({ "index": track_index, "old_name": old, "name": clean }))
    }

    fn delete_track(&self, _t: usize, _r: bool) -> Result<Value> { Err(NaveMixError::Backend("Cannot delete a hardware channel.".into())) }
    fn set_track_color(&self, track_index: usize, color_name: &str, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].color = color_name.to_string();
        Ok(json!({ "index": track_index, "color": color_name }))
    }

    fn set_volume(&self, track_index: usize, db: f64, is_return: bool) -> Result<Value> {
        let clamped = round_n(db.clamp(-70.0, 10.0), 2);
        let norm = db_to_soundcraft_ui(clamped);
        let key = if is_return {
            format!("f.{track_index}.mix")
        } else {
            self.ensure_channel(track_index)?;
            format!("i.{track_index}.mix")
        };
        self.send_raw(&format_soundcraft_setd(&key, &format!("{norm:.4}")))?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_return {
            if let Some(r) = guard.returns.get_mut(track_index) { r.volume_db = clamped; }
        } else {
            guard.tracks[track_index].volume_db = clamped;
        }
        Ok(json!({ "volume_db": clamped }))
    }

    fn set_pan(&self, track_index: usize, pan: f64, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let clamped = round_n(pan.clamp(-1.0, 1.0), 3);
        let norm = ((clamped + 1.0) * 0.5).clamp(0.0, 1.0);
        self.send_raw(&format_soundcraft_setd(&format!("i.{track_index}.pan"), &format!("{norm:.4}")))?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].pan = clamped;
        Ok(json!({ "pan": clamped }))
    }

    fn set_mute(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        let key = if is_return {
            format!("f.{track_index}.mute")
        } else {
            self.ensure_channel(track_index)?;
            format!("i.{track_index}.mute")
        };
        self.send_raw(&format_soundcraft_setd(&key, if on { "1" } else { "0" }))?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if is_return {
            if let Some(r) = guard.returns.get_mut(track_index) { r.mute = on; }
        } else {
            guard.tracks[track_index].mute = on;
        }
        Ok(json!({ "mute": on }))
    }

    fn set_solo(&self, track_index: usize, on: bool, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let _ = self.send_raw(&format_soundcraft_setd(&format!("i.{track_index}.solo"), if on { "1" } else { "0" }));
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].solo = on;
        Ok(json!({ "solo": on }))
    }

    fn set_send(&self, track_index: usize, return_index: usize, db: f64, _r: bool) -> Result<Value> {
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
    fn set_output(&self, track_index: usize, ot: &str, ch: &str, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].output = RoutingSide { route_type: ot.into(), channel: ch.into() };
        Ok(json!({ "output": { "type": ot, "channel": ch } }))
    }
    fn list_presets(&self, _d: &str) -> Result<Vec<String>> { Ok(Vec::new()) }
    fn load_device(&self, _t: usize, _d: &str, _p: Option<&str>, _r: bool) -> Result<Value> { Err(NaveMixError::Backend("Soundcraft Ui has built-in dbx/Lexicon processing.".into())) }
    fn remove_device(&self, _t: usize, _d: &str, _r: bool) -> Result<Value> { Err(NaveMixError::Backend("Built-in channel processing cannot be removed.".into())) }
    fn set_effect_macro(&self, _t: usize, _d: &str, _m: &str, _v: Value, _r: bool) -> Result<Value> { Err(NaveMixError::Backend("Adjust Lexicon FX directly on the Soundcraft desk.".into())) }

    fn set_eq_band(&self, track_index: usize, band: u8, on: Option<bool>, filter_type: Option<EqFilterType>, freq_hz: Option<f64>, gain_db: Option<f64>, q: Option<f64>, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let b = band.clamp(1, 4);
        if let Some(g) = gain_db {
            let norm = ((g + 20.0) / 40.0).clamp(0.0, 1.0);
            let _ = self.send_raw(&format_soundcraft_setd(&format!("i.{track_index}.eq.b{b}.gain"), &format!("{norm:.4}")));
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let tr = &mut guard.tracks[track_index];
        tr.eq = Some(merge_eq(tr.eq.as_ref(), &[EqBandUpdate { band, on, filter_type, freq_hz, gain_db, q }], false));
        Ok(json!({ "band": b, "gain_db": gain_db }))
    }

    fn reset_eq(&self, track_index: usize, _r: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        for b in 1..=4 {
            let _ = self.send_raw(&format_soundcraft_setd(&format!("i.{track_index}.eq.b{b}.gain"), "0.5"));
        }
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].eq = Some(default_flat_eq());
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
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let name = guard.scenes.get(scene_index).map(|s| s.name.clone()).unwrap_or_else(|| "Default".into());
        let _ = self.send_raw(&format!("LOADSNAPSHOT^Default^{name}\n"));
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
