//! Self-reconnecting TCP client for the NaveMixLink Control Surface inside Ableton Live 12.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};

use crate::backends::SessionBackend;
use crate::backends::simulated::stock_devices_map;
use crate::error::{NaveMixError, Result};
use crate::models::{
    ClipInfo, DeviceState, EqBand, EqFilterType, EqState, LiveMetersFrame, Locator, MasterState,
    MeterReading, MonitorMode, ReturnState, RoutingSide, SendLevel, SessionSnapshot, SongScene,
    TrackKind, TrackState, color_rgb, nearest_color_name,
};
use crate::parts::{classify_folder, default_keeps_key};

pub struct AbletonLiveBackend {
    host: String,
    port: u16,
    timeout: Duration,
    conn: Mutex<Option<TcpStream>>,
}

impl AbletonLiveBackend {
    pub fn new(host: String, port: u16) -> Self {
        Self {
            host,
            port,
            timeout: Duration::from_secs(8),
            conn: Mutex::new(None),
        }
    }

    fn connect_addr(&self) -> Result<SocketAddr> {
        let addr_str = format!("{}:{}", self.host, self.port);
        addr_str
            .to_socket_addrs()
            .ok()
            .and_then(|mut it| it.next())
            .ok_or_else(|| NaveMixError::BackendUnavailable(format!("Invalid Ableton address {addr_str}")))
    }

    fn send_cmd(&self, cmd: &str, args: Value) -> Result<Value> {
        let payload = format!("{}\n", json!({ "cmd": cmd, "args": args }));
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());

        for attempt in 0..2 {
            if guard.is_none() {
                let addr = self.connect_addr()?;
                match TcpStream::connect_timeout(&addr, self.timeout) {
                    Ok(stream) => {
                        let _ = stream.set_read_timeout(Some(self.timeout));
                        let _ = stream.set_write_timeout(Some(self.timeout));
                        *guard = Some(stream);
                    }
                    Err(_) => {
                        return Err(NaveMixError::BackendUnavailable(format!(
                            "Can't reach Ableton Live on {}:{}. Open Ableton and enable NaveMixLink under Link, Tempo & MIDI.",
                            self.host, self.port
                        )));
                    }
                }
            }

            let Some(stream) = guard.as_mut() else {
                continue;
            };
            let res: std::io::Result<String> = (|| {
                stream.write_all(payload.as_bytes())?;
                stream.flush()?;
                let mut reader = BufReader::new(&*stream);
                let mut line = String::new();
                let n = reader.read_line(&mut line)?;
                if n == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionReset,
                        "Ableton closed connection",
                    ));
                }
                Ok(line)
            })();

            match res {
                Ok(line) => {
                    let msg: Value = serde_json::from_str(&line).map_err(|e| {
                        NaveMixError::Backend(format!("Malformed response from Ableton: {e}"))
                    })?;
                    if !msg["ok"].as_bool().unwrap_or(false) {
                        return Err(NaveMixError::Backend(
                            msg["error"].as_str().unwrap_or("Ableton command failed.").to_string(),
                        ));
                    }
                    return Ok(msg["result"].clone());
                }
                Err(err) => {
                    *guard = None;
                    if attempt == 1 {
                        return Err(NaveMixError::BackendUnavailable(format!(
                            "Lost touch with Ableton Live: {err}"
                        )));
                    }
                }
            }
        }
        Err(NaveMixError::BackendUnavailable("Lost touch with Ableton Live.".into()))
    }
}

fn parse_eq(val: &Value) -> Option<EqState> {
    let obj = val.as_object()?;
    let mut bands = Vec::new();
    if let Some(arr) = obj.get("bands").and_then(Value::as_array) {
        for b in arr {
            bands.push(EqBand {
                band: b["band"].as_u64().unwrap_or(1) as u8,
                on: b["on"].as_bool().unwrap_or(false),
                filter_type: EqFilterType::from_live_name(b["type"].as_str().unwrap_or("Bell")),
                freq_hz: b["freq_hz"].as_f64().unwrap_or(1000.0),
                gain_db: b["gain_db"].as_f64().unwrap_or(0.0),
                q: b["q"].as_f64().unwrap_or(0.71),
            });
        }
    }
    Some(EqState {
        on: obj.get("on").and_then(Value::as_bool).unwrap_or(true),
        bands,
    })
}

impl SessionBackend for AbletonLiveBackend {
    fn name(&self) -> &'static str {
        "ableton"
    }

    fn ping(&self) -> bool {
        self.send_cmd("ping", json!({}))
            .map(|v| v.as_str() == Some("pong"))
            .unwrap_or(false)
    }

    fn snapshot(&self) -> SessionSnapshot {
        let raw = match self.send_cmd("get_snapshot", json!({})) {
            Ok(v) => v,
            Err(e) => {
                return SessionSnapshot {
                    backend: "ableton".into(),
                    connected: false,
                    backend_error: Some(e.to_string()),
                    tempo: 72.0,
                    time_sig_num: 4,
                    time_sig_den: 4,
                    is_playing: false,
                    active_scene_index: None,
                    tracks: Vec::new(),
                    returns: Vec::new(),
                    master: MasterState::default(),
                    scenes: Vec::new(),
                    locators: Vec::new(),
                    available_inputs: Vec::new(),
                    available_outputs: Vec::new(),
                    stock_devices: stock_devices_map(),
                };
            }
        };

        let mut tracks = Vec::new();
        if let Some(arr) = raw["tracks"].as_array() {
            for t in arr {
                let name = t["name"].as_str().unwrap_or("Track").to_string();
                let rgb = t["color"].as_u64().unwrap_or(0x737B87) as u32;
                let cname = nearest_color_name(rgb);
                let in_type = t["input"]["type"].as_str().unwrap_or("No Input").to_string();
                let in_ch = t["input"]["channel"].as_str().unwrap_or("").to_string();
                let out_type = t["output"]["type"].as_str().unwrap_or("Master").to_string();
                let out_ch = t["output"]["channel"].as_str().unwrap_or("").to_string();
                let mon = match t["monitoring"].as_str().unwrap_or("off") {
                    "in" => MonitorMode::In,
                    "auto" => MonitorMode::Auto,
                    _ => MonitorMode::Off,
                };
                let sends = t["sends"]
                    .as_array()
                    .map(|sa| {
                        sa.iter()
                            .enumerate()
                            .map(|(i, s)| SendLevel {
                                return_index: i,
                                return_name: s["return"].as_str().unwrap_or("Return").to_string(),
                                level_db: s["level_db"].as_f64().unwrap_or(-70.0),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let clips = t["clips"]
                    .as_array()
                    .map(|ca| {
                        ca.iter()
                            .map(|c| ClipInfo {
                                scene_index: c["scene_index"].as_u64().unwrap_or(0) as usize,
                                name: c["name"].as_str().unwrap_or("").to_string(),
                                file_path: None,
                                length_sec: c["length"].as_f64().unwrap_or(0.0),
                                gain_db: c["gain_db"].as_f64().unwrap_or(0.0),
                                active: c["active"].as_bool().unwrap_or(true),
                                pitch_semitones: 0,
                                warped: false,
                                is_playing: c["is_playing"].as_bool().unwrap_or(false),
                                loud_dbfs: None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let devices = t["devices"]
                    .as_array()
                    .map(|da| {
                        da.iter()
                            .filter_map(Value::as_str)
                            .map(|d| DeviceState {
                                name: d.to_string(),
                                preset: None,
                                enabled: true,
                                macros: BTreeMap::new(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let peak = t["meter"]["peak"].as_f64().unwrap_or(0.0);
                let avg = t["meter"]["average"].as_f64().unwrap_or(0.0);
                tracks.push(TrackState {
                    index: t["index"].as_u64().unwrap_or(tracks.len() as u64) as usize,
                    folder: classify_folder(&name),
                    keeps_key: default_keeps_key(&name),
                    is_live_input: in_type == "Ext. In",
                    name,
                    kind: if t["is_midi"].as_bool().unwrap_or(false) {
                        TrackKind::Midi
                    } else {
                        TrackKind::Audio
                    },
                    color: cname,
                    color_rgb: rgb,
                    volume_db: t["volume_db"].as_f64().unwrap_or(-70.0),
                    pan: t["pan_value"].as_f64().unwrap_or(0.0),
                    mute: t["mute"].as_bool().unwrap_or(false),
                    solo: t["solo"].as_bool().unwrap_or(false),
                    record_arm: t["arm"].as_bool().unwrap_or(false),
                    monitoring: mon,
                    input: RoutingSide { route_type: in_type, channel: in_ch },
                    output: RoutingSide { route_type: out_type, channel: out_ch },
                    sends,
                    devices,
                    eq: parse_eq(&t["eq"]),
                    clips,
                    meter: MeterReading { peak, average: avg, clipping: peak >= 0.99 },
                });
            }
        }

        let mut returns = Vec::new();
        if let Some(arr) = raw["returns"].as_array() {
            for (idx, r) in arr.iter().enumerate() {
                returns.push(ReturnState {
                    index: r["index"].as_u64().unwrap_or(idx as u64) as usize,
                    letter: ((b'A' + idx as u8) as char).to_string(),
                    name: r["name"].as_str().unwrap_or("Return").to_string(),
                    color: "indigo".into(),
                    volume_db: r["volume_db"].as_f64().unwrap_or(-70.0),
                    pan: r["pan_value"].as_f64().unwrap_or(0.0),
                    mute: r["mute"].as_bool().unwrap_or(false),
                    solo: r["solo"].as_bool().unwrap_or(false),
                    output: RoutingSide {
                        route_type: r["output"]["type"].as_str().unwrap_or("Master").to_string(),
                        channel: r["output"]["channel"].as_str().unwrap_or("").to_string(),
                    },
                    devices: r["devices"]
                        .as_array()
                        .map(|da| {
                            da.iter()
                                .filter_map(Value::as_str)
                                .map(|d| DeviceState {
                                    name: d.to_string(),
                                    preset: None,
                                    enabled: true,
                                    macros: BTreeMap::new(),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    eq: parse_eq(&r["eq"]),
                    meter: MeterReading {
                        peak: r["meter"]["peak"].as_f64().unwrap_or(0.0),
                        average: r["meter"]["average"].as_f64().unwrap_or(0.0),
                        clipping: false,
                    },
                });
            }
        }

        let scenes = raw["scenes"]
            .as_array()
            .map(|sa| {
                sa.iter()
                    .map(|s| SongScene {
                        index: s["index"].as_u64().unwrap_or(0) as usize,
                        name: s["name"].as_str().unwrap_or("Song").to_string(),
                        bpm: s["tempo"].as_f64(),
                        key: None,
                        transpose: s["transpose"].as_i64().map(|v| v as i32),
                        is_playing: false,
                        sections: Vec::new(),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let locators = raw["locators"]
            .as_array()
            .map(|la| {
                la.iter()
                    .map(|l| Locator {
                        index: l["index"].as_u64().unwrap_or(0) as usize,
                        name: l["name"].as_str().unwrap_or("").to_string(),
                        time_beats: l["time"].as_f64().unwrap_or(0.0),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let ext_outs = raw["ext_outputs"]
            .as_array()
            .map(|ea| ea.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_else(|| vec!["1/2".into(), "3/4".into()]);

        SessionSnapshot {
            backend: "ableton".into(),
            connected: true,
            backend_error: None,
            tempo: raw["song"]["tempo"].as_f64().unwrap_or(72.0),
            time_sig_num: raw["song"]["numerator"].as_u64().unwrap_or(4) as u8,
            time_sig_den: raw["song"]["denominator"].as_u64().unwrap_or(4) as u8,
            is_playing: raw["song"]["is_playing"].as_bool().unwrap_or(false),
            active_scene_index: None,
            tracks,
            returns,
            master: MasterState {
                volume_db: raw["master"]["volume_db"].as_f64().unwrap_or(0.0),
                meter: MeterReading {
                    peak: raw["master"]["meter"]["peak"].as_f64().unwrap_or(0.0),
                    average: raw["master"]["meter"]["average"].as_f64().unwrap_or(0.0),
                    clipping: false,
                },
            },
            scenes,
            locators,
            available_inputs: vec!["1", "2", "3", "4", "5", "6", "7", "8", "1/2", "3/4"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            available_outputs: ext_outs,
            stock_devices: stock_devices_map(),
        }
    }

    fn live_meters(&self) -> LiveMetersFrame {
        match self.send_cmd("get_live_meters", json!({})) {
            Ok(v) => serde_json::from_value(v).unwrap_or_default(),
            Err(_) => LiveMetersFrame::default(),
        }
    }

    fn reset_meters(&self) -> Result<()> {
        let _ = self.send_cmd("reset_meters", json!({}))?;
        Ok(())
    }

    fn get_meters(&self) -> Result<Value> {
        self.send_cmd("get_meters", json!({}))
    }

    fn create_track(&self, name: &str, kind: TrackKind) -> Result<Value> {
        let cmd = match kind {
            TrackKind::Midi => "create_midi_track",
            TrackKind::Audio => "create_audio_track",
        };
        self.send_cmd(cmd, json!({ "name": name }))
    }

    fn create_return(&self, name: &str) -> Result<Value> {
        self.send_cmd("create_return_track", json!({ "name": name }))
    }

    fn rename_track(&self, track_index: usize, new_name: &str, is_return: bool) -> Result<Value> {
        self.send_cmd("set_track_name", json!({ "track_index": track_index, "name": new_name, "is_return": is_return }))
    }

    fn delete_track(&self, track_index: usize, is_return: bool) -> Result<Value> {
        self.send_cmd("delete_track", json!({ "track_index": track_index, "is_return": is_return }))
    }

    fn set_track_color(&self, track_index: usize, color_name: &str, is_return: bool) -> Result<Value> {
        let rgb = color_rgb(color_name).unwrap_or(0x737B87);
        self.send_cmd("set_track_color", json!({ "track_index": track_index, "rgb": rgb, "is_return": is_return }))
    }

    fn set_volume(&self, track_index: usize, db: f64, is_return: bool) -> Result<Value> {
        let mut res = self.send_cmd("set_volume", json!({ "track_index": track_index, "db": db, "is_return": is_return }))?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("volume_db".into(), json!(db));
        }
        Ok(res)
    }

    fn set_pan(&self, track_index: usize, pan: f64, is_return: bool) -> Result<Value> {
        self.send_cmd("set_pan", json!({ "track_index": track_index, "pan": pan, "is_return": is_return }))
    }

    fn set_mute(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        self.send_cmd("set_mute", json!({ "track_index": track_index, "on": on, "is_return": is_return }))
    }

    fn set_solo(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        self.send_cmd("set_solo", json!({ "track_index": track_index, "on": on, "is_return": is_return }))
    }

    fn set_send(&self, track_index: usize, return_index: usize, db: f64, is_return: bool) -> Result<Value> {
        self.send_cmd("set_send", json!({ "track_index": track_index, "return_index": return_index, "db": db, "is_return": is_return }))
    }

    fn set_record_arm(&self, track_index: usize, on: bool) -> Result<Value> {
        self.send_cmd("set_arm", json!({ "track_index": track_index, "on": on }))
    }

    fn set_monitoring(&self, track_index: usize, mode: MonitorMode) -> Result<Value> {
        self.send_cmd("set_monitoring", json!({ "track_index": track_index, "mode": mode.as_str() }))
    }

    fn set_input(&self, track_index: usize, input_type: &str, channel: &str) -> Result<Value> {
        let ch = if channel.is_empty() { Value::Null } else { json!(channel) };
        self.send_cmd("set_routing", json!({ "track_index": track_index, "direction": "input", "type_name": input_type, "channel_name": ch }))
    }

    fn set_output(&self, track_index: usize, output_type: &str, channel: &str, is_return: bool) -> Result<Value> {
        let ch = if channel.is_empty() { Value::Null } else { json!(channel) };
        self.send_cmd("set_routing", json!({ "track_index": track_index, "direction": "output", "type_name": output_type, "channel_name": ch, "is_return": is_return }))
    }

    fn list_presets(&self, device_name: &str) -> Result<Vec<String>> {
        let v = self.send_cmd("list_presets", json!({ "device_name": device_name }))?;
        Ok(v.as_array()
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default())
    }

    fn load_device(&self, track_index: usize, device_name: &str, preset: Option<&str>, is_return: bool) -> Result<Value> {
        self.send_cmd("load_device", json!({ "track_index": track_index, "device_name": device_name, "preset": preset, "is_return": is_return }))
    }

    fn remove_device(&self, track_index: usize, device_name: &str, is_return: bool) -> Result<Value> {
        let devs = self.send_cmd("list_devices", json!({ "track_index": track_index, "is_return": is_return }))?;
        if let Some(arr) = devs.as_array() {
            for d in arr.iter().rev() {
                if d["name"].as_str().map(|s| s.eq_ignore_ascii_case(device_name)).unwrap_or(false)
                    && let Some(idx) = d["index"].as_u64()
                {
                    return self.send_cmd("delete_device", json!({ "track_index": track_index, "device_index": idx, "is_return": is_return }));
                }
            }
        }
        Err(NaveMixError::Backend(format!("No device named \"{device_name}\" found on track.")))
    }

    fn set_effect_macro(&self, track_index: usize, device_name: &str, macro_name: &str, value: Value, is_return: bool) -> Result<Value> {
        self.send_cmd("set_effect_macro", json!({ "track_index": track_index, "device_name": device_name, "macro_name": macro_name, "value": value, "is_return": is_return }))
    }

    fn set_eq_band(&self, track_index: usize, band: u8, on: Option<bool>, filter_type: Option<EqFilterType>, freq_hz: Option<f64>, gain_db: Option<f64>, q: Option<f64>, is_return: bool) -> Result<Value> {
        self.send_cmd(
            "set_eq_band",
            json!({
                "track_index": track_index,
                "band": band,
                "on": on,
                "type_index": filter_type.map(|f| f.live_index()),
                "freq_hz": freq_hz,
                "gain_db": gain_db,
                "q": q,
                "is_return": is_return,
            }),
        )
    }

    fn reset_eq(&self, track_index: usize, is_return: bool) -> Result<Value> {
        self.send_cmd("reset_eq", json!({ "track_index": track_index, "is_return": is_return }))
    }

    fn set_tempo(&self, bpm: f64) -> Result<Value> {
        self.send_cmd("set_tempo", json!({ "bpm": bpm }))
    }

    fn play(&self) -> Result<Value> {
        self.send_cmd("play", json!({}))
    }

    fn stop(&self) -> Result<Value> {
        self.send_cmd("stop", json!({}))
    }

    fn create_scene(&self, name: &str, bpm: Option<f64>, index: Option<usize>) -> Result<Value> {
        self.send_cmd("create_scene", json!({ "name": name, "bpm": bpm, "index": index }))
    }

    fn move_scene(&self, scene_index: usize, to_index: usize) -> Result<Value> {
        self.send_cmd("move_scene", json!({ "scene_index": scene_index, "to_index": to_index }))
    }

    fn update_scene(&self, scene_index: usize, name: Option<&str>, bpm: Option<f64>, _key: Option<&str>) -> Result<Value> {
        self.send_cmd("set_scene", json!({ "scene_index": scene_index, "name": name, "bpm": bpm }))
    }

    fn delete_scene(&self, scene_index: usize) -> Result<Value> {
        self.send_cmd("delete_scene", json!({ "scene_index": scene_index }))
    }

    fn fire_scene(&self, scene_index: usize) -> Result<Value> {
        self.send_cmd("fire_scene", json!({ "scene_index": scene_index }))
    }

    fn next_scene(&self) -> Result<Value> {
        self.send_cmd("next_scene", json!({}))
    }

    fn transpose_scene(&self, scene_index: usize, semitones: i32, skip_tracks: Option<&[usize]>) -> Result<Value> {
        self.send_cmd("transpose_song", json!({ "scene_index": scene_index, "semitones": semitones, "skip_tracks": skip_tracks }))
    }

    fn import_audio(&self, track_index: usize, scene_index: usize, file_path: &str, name: Option<&str>, gain_db: f64) -> Result<Value> {
        self.send_cmd("import_audio", json!({ "track_index": track_index, "scene_index": scene_index, "file_path": file_path, "name": name, "gain_db": gain_db }))
    }

    fn set_clip_gain(&self, track_index: usize, scene_index: usize, db: f64) -> Result<Value> {
        self.send_cmd("set_clip_gain", json!({ "track_index": track_index, "scene_index": scene_index, "db": db }))
    }

    fn set_clip_active(&self, track_index: usize, scene_index: usize, on: bool) -> Result<Value> {
        self.send_cmd("set_clip_active", json!({ "track_index": track_index, "scene_index": scene_index, "on": on }))
    }

    fn delete_clip(&self, track_index: usize, scene_index: usize) -> Result<Value> {
        self.send_cmd("delete_clip", json!({ "track_index": track_index, "scene_index": scene_index }))
    }

    fn add_locator(&self, time_beats: f64, name: &str) -> Result<Value> {
        self.send_cmd("add_locator", json!({ "time": time_beats, "name": name }))
    }

    fn jump_to_locator(&self, locator_index: usize) -> Result<Value> {
        self.send_cmd("jump_to_locator", json!({ "locator_index": locator_index }))
    }

    fn undo(&self) -> Result<Value> {
        self.send_cmd("undo", json!({}))
    }
}
