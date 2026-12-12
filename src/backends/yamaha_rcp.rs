//! Official Yamaha Remote Control Protocol (RCP) TCP driver (port 49280) for Yamaha TF, QL, CL, DM3, DM7, and Rivage consoles.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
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

/// Convert dB (-inf..+10 dB) into Yamaha RCP hundredths-of-a-dB integer (-32768 for -inf, -13800..+1000).
pub fn db_to_yamaha_rcp(db: f64) -> i32 {
    if db <= -69.5 {
        -32768
    } else {
        (db.clamp(-138.0, 10.0) * 100.0).round() as i32
    }
}

/// Format an official Yamaha RCP `set` command line (newline terminated).
pub fn format_rcp_command(path: &str, ch: usize, idx2: usize, value: &str) -> String {
    format!("set {path} {ch} {idx2} {value}\n")
}

struct YamahaState {
    tracks: Vec<TrackState>,
    returns: Vec<ReturnState>,
    scenes: Vec<SongScene>,
    active_scene: Option<usize>,
    last_ping: Option<(Instant, bool, Option<String>)>,
}

pub struct YamahaRcpBackend {
    host: String,
    port: u16,
    timeout: Duration,
    state: Mutex<YamahaState>,
}

impl YamahaRcpBackend {
    pub fn new(host: String, port: u16, channels: usize) -> Self {
        let count = channels.clamp(1, 64);
        let slate = color_rgb("slate").unwrap_or(0x737B87);
        let returns = vec![
            ReturnState {
                index: 0,
                letter: "A".into(),
                name: "Mix 1 (Reverb)".into(),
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
                name: "Mix 2 (Delay)".into(),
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
                name: format!("CH {:02}", i + 1),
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
                    SendLevel { return_index: 0, return_name: "Mix 1 (Reverb)".into(), level_db: -70.0 },
                    SendLevel { return_index: 1, return_name: "Mix 2 (Delay)".into(), level_db: -70.0 },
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
                name: format!("Scene {:03}", i + 1),
                bpm: None,
                key: None,
                transpose: None,
                is_playing: i == 0,
                sections: Vec::new(),
            })
            .collect();

        Self {
            host,
            port,
            timeout: Duration::from_millis(600),
            state: Mutex::new(YamahaState {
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
            .ok_or_else(|| NaveMixError::BackendUnavailable(format!("Invalid Yamaha address {addr_str}")))
    }

    fn send_rcp(&self, line: &str) -> Result<String> {
        let addr = self.resolve_addr()?;
        let mut stream = TcpStream::connect_timeout(&addr, self.timeout).map_err(|e| {
            NaveMixError::BackendUnavailable(format!(
                "Yamaha console not reachable at {}:{} ({e})",
                self.host, self.port
            ))
        })?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        stream.write_all(line.as_bytes())?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let mut reply = String::new();
        let _ = reader.read_line(&mut reply);
        Ok(reply.trim().to_string())
    }

    fn cached_ping(&self) -> (bool, Option<String>) {
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, ok, ref info)) = guard.last_ping
                && ts.elapsed() < Duration::from_secs(3)
            {
                return (ok, info.clone());
            }
        }
        let (ok, info) = match self.send_rcp("devstatus runmode\n") {
            Ok(resp) if !resp.is_empty() => (true, Some(resp)),
            Ok(_) => (true, Some("Yamaha RCP connected".into())),
            Err(_) => (false, None),
        };
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.last_ping = Some((Instant::now(), ok, info.clone()));
        (ok, info)
    }

    fn ensure_channel(&self, idx: usize) -> Result<()> {
        let len = self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks.len();
        if idx >= len {
            return Err(NaveMixError::Validation(format!(
                "Yamaha channel {} out of range (1..{len}).",
                idx + 1
            )));
        }
        Ok(())
    }
}

impl SessionBackend for YamahaRcpBackend {
    fn name(&self) -> &'static str {
        "yamaha_rcp"
    }

    fn ping(&self) -> bool {
        self.cached_ping().0
    }

    fn snapshot(&self) -> SessionSnapshot {
        let (connected, info) = self.cached_ping();
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let n = guard.tracks.len();
        SessionSnapshot {
            backend: "yamaha_rcp".into(),
            connected,
            backend_error: if connected {
                None
            } else {
                Some(format!(
                    "Yamaha TF/QL/CL/DM console not responding at {}:{} (ensure TCP RCP is enabled on the desk)",
                    self.host, self.port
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
            available_outputs: vec!["Stereo L/R".into(), "Mix 1/2 (IEM)".into(), "Mix 3/4 (IEM)".into(), "Matrix 1/2 (Stream)".into()],
            stock_devices: {
                let mut m = BTreeMap::new();
                if let Some(hw) = info {
                    m.insert("Yamaha RCP Status".into(), vec![hw]);
                }
                m
            },
        }
    }

    fn live_meters(&self) -> LiveMetersFrame {
        LiveMetersFrame::default()
    }

    fn reset_meters(&self) -> Result<()> { Ok(()) }
    fn get_meters(&self) -> Result<Value> { Ok(json!({ "tracks": [] })) }

    fn create_track(&self, _name: &str, _kind: TrackKind) -> Result<Value> {
        Err(NaveMixError::Backend("Yamaha input channels are fixed in hardware; rename an existing channel instead.".into()))
    }

    fn create_return(&self, _name: &str) -> Result<Value> {
        Err(NaveMixError::Backend("Yamaha Mix/FX buses are configured on the console.".into()))
    }

    fn rename_track(&self, track_index: usize, new_name: &str, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let clean: String = new_name.replace('"', "'").chars().take(12).collect();
        let cmd = format_rcp_command("MIXER:Current/InCh/Label/Name", track_index, 0, &format!("\"{clean}\""));
        self.send_rcp(&cmd)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let tr = &mut guard.tracks[track_index];
        let old = std::mem::replace(&mut tr.name, clean.clone());
        tr.folder = classify_folder(&clean);
        tr.color = folder_color(tr.folder).to_string();
        Ok(json!({ "index": track_index, "old_name": old, "name": clean }))
    }

    fn delete_track(&self, _track_index: usize, _is_return: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Cannot delete a Yamaha hardware channel; mute it instead.".into()))
    }

    fn set_track_color(&self, track_index: usize, color_name: &str, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let ycolor = match color_name {
            "coral" | "crimson" => "Red",
            "sage" => "Green",
            "gold" | "amber" => "Yellow",
            "cobalt" | "sky" => "Blue",
            "plum" | "indigo" => "Purple",
            "teal" => "Cyan",
            _ => "White",
        };
        let cmd = format_rcp_command("MIXER:Current/InCh/Label/Color", track_index, 0, &format!("\"{ycolor}\""));
        let _ = self.send_rcp(&cmd);
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].color = color_name.to_string();
        Ok(json!({ "index": track_index, "color": color_name }))
    }

    fn set_volume(&self, track_index: usize, db: f64, is_return: bool) -> Result<Value> {
        let clamped = round_n(db.clamp(-70.0, 10.0), 2);
        let rcp_val = db_to_yamaha_rcp(clamped);
        if is_return {
            let cmd = format_rcp_command("MIXER:Current/Mix/Fader/Level", track_index, 0, &rcp_val.to_string());
            self.send_rcp(&cmd)?;
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = guard.returns.get_mut(track_index) {
                r.volume_db = clamped;
            }
            return Ok(json!({ "volume_db": clamped }));
        }
        self.ensure_channel(track_index)?;
        let cmd = format_rcp_command("MIXER:Current/InCh/Fader/Level", track_index, 0, &rcp_val.to_string());
        self.send_rcp(&cmd)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].volume_db = clamped;
        Ok(json!({ "volume_db": clamped }))
    }

    fn set_pan(&self, track_index: usize, pan: f64, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let clamped = round_n(pan.clamp(-1.0, 1.0), 3);
        let ypan = (clamped * 63.0).round() as i32;
        let cmd = format_rcp_command("MIXER:Current/InCh/ToSt/Pan", track_index, 0, &ypan.to_string());
        self.send_rcp(&cmd)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].pan = clamped;
        Ok(json!({ "pan": clamped }))
    }

    fn set_mute(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        // Yamaha Fader/On: 1 = active (unmuted), 0 = muted
        let y_on = if on { "0" } else { "1" };
        if is_return {
            let cmd = format_rcp_command("MIXER:Current/Mix/Fader/On", track_index, 0, y_on);
            self.send_rcp(&cmd)?;
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = guard.returns.get_mut(track_index) {
                r.mute = on;
            }
            return Ok(json!({ "mute": on }));
        }
        self.ensure_channel(track_index)?;
        let cmd = format_rcp_command("MIXER:Current/InCh/Fader/On", track_index, 0, y_on);
        self.send_rcp(&cmd)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].mute = on;
        Ok(json!({ "mute": on }))
    }

    fn set_solo(&self, track_index: usize, on: bool, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let cmd = format_rcp_command("MIXER:Current/InCh/Cue", track_index, 0, if on { "1" } else { "0" });
        let _ = self.send_rcp(&cmd);
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].solo = on;
        Ok(json!({ "solo": on }))
    }

    fn set_send(&self, track_index: usize, return_index: usize, db: f64, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let clamped = round_n(db.clamp(-70.0, 10.0), 2);
        let cmd = format_rcp_command(
            "MIXER:Current/InCh/ToMix/Level",
            track_index,
            return_index,
            &db_to_yamaha_rcp(clamped).to_string(),
        );
        self.send_rcp(&cmd)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = guard.tracks[track_index].sends.get_mut(return_index) {
            s.level_db = clamped;
        }
        Ok(json!({ "level_db": clamped }))
    }

    fn set_record_arm(&self, _track_index: usize, _on: bool) -> Result<Value> { Ok(json!({ "record_arm": false })) }
    fn set_monitoring(&self, _track_index: usize, _mode: MonitorMode) -> Result<Value> { Ok(json!({ "monitoring": "in" })) }

    fn set_input(&self, _track_index: usize, input_type: &str, channel: &str) -> Result<Value> {
        Ok(json!({ "input": { "type": input_type, "channel": channel } }))
    }

    fn set_output(&self, track_index: usize, output_type: &str, channel: &str, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        let to_st = if output_type == "Master" { "1" } else { "0" };
        let cmd = format_rcp_command("MIXER:Current/InCh/ToSt/On", track_index, 0, to_st);
        self.send_rcp(&cmd)?;
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].output = RoutingSide {
            route_type: output_type.to_string(),
            channel: channel.to_string(),
        };
        Ok(json!({ "output": { "type": output_type, "channel": channel } }))
    }

    fn list_presets(&self, _device_name: &str) -> Result<Vec<String>> { Ok(Vec::new()) }
    fn load_device(&self, _t: usize, _d: &str, _p: Option<&str>, _r: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Yamaha channels include built-in HPF, 4-band PEQ, Gate, and Comp.".into()))
    }
    fn remove_device(&self, _t: usize, _d: &str, _r: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Built-in Yamaha channel processing cannot be removed.".into()))
    }
    fn set_effect_macro(&self, _t: usize, _d: &str, _m: &str, _v: Value, _r: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Effect racks are managed directly on the Yamaha desk.".into()))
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
        _is_return: bool,
    ) -> Result<Value> {
        self.ensure_channel(track_index)?;
        if band == 1 && matches!(filter_type, Some(EqFilterType::LowCut | EqFilterType::LowCut48)) {
            let _ = self.send_rcp(&format_rcp_command(
                "MIXER:Current/InCh/HPF/On",
                track_index,
                0,
                if on != Some(false) { "1" } else { "0" },
            ));
            if let Some(hz) = freq_hz {
                let _ = self.send_rcp(&format_rcp_command(
                    "MIXER:Current/InCh/HPF/Freq",
                    track_index,
                    0,
                    &(hz.clamp(20.0, 600.0).round() as i32).to_string(),
                ));
            }
        } else {
            let bname = match band.clamp(1, 4) {
                1 => "Low",
                2 => "LowMid",
                3 => "HighMid",
                _ => "High",
            };
            let _ = self.send_rcp(&format_rcp_command("MIXER:Current/InCh/EQ/On", track_index, 0, "1"));
            if let Some(g) = gain_db {
                let v = (g.clamp(-18.0, 18.0) * 100.0).round() as i32;
                let _ = self.send_rcp(&format_rcp_command(
                    &format!("MIXER:Current/InCh/EQ/{bname}Gain"),
                    track_index,
                    0,
                    &v.to_string(),
                ));
            }
            if let Some(hz) = freq_hz {
                let v = (hz.clamp(20.0, 20000.0) * 100.0).round() as i32;
                let _ = self.send_rcp(&format_rcp_command(
                    &format!("MIXER:Current/InCh/EQ/{bname}Freq"),
                    track_index,
                    0,
                    &v.to_string(),
                ));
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

    fn reset_eq(&self, track_index: usize, _is_return: bool) -> Result<Value> {
        self.ensure_channel(track_index)?;
        for bname in ["Low", "LowMid", "HighMid", "High"] {
            let _ = self.send_rcp(&format_rcp_command(
                &format!("MIXER:Current/InCh/EQ/{bname}Gain"),
                track_index,
                0,
                "0",
            ));
        }
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tracks[track_index].eq = Some(default_flat_eq());
        Ok(json!({ "reset": true }))
    }

    fn set_tempo(&self, _bpm: f64) -> Result<Value> { Err(NaveMixError::Backend("Yamaha console does not host playback tempo.".into())) }
    fn play(&self) -> Result<Value> { Err(NaveMixError::Backend("Yamaha console does not host multitrack playback.".into())) }
    fn stop(&self) -> Result<Value> { Ok(json!({ "is_playing": false })) }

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

    fn move_scene(&self, _a: usize, _b: usize) -> Result<Value> { Ok(json!({ "ok": true })) }
    fn update_scene(&self, scene_index: usize, name: Option<&str>, _bpm: Option<f64>, key: Option<&str>) -> Result<Value> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sc) = guard.scenes.get_mut(scene_index) {
            if let Some(n) = name { sc.name = n.to_string(); }
            if let Some(k) = key { sc.key = Some(k.to_string()); }
            return Ok(json!({ "index": scene_index, "name": sc.name }));
        }
        Err(NaveMixError::Validation("Scene index out of range.".into()))
    }
    fn delete_scene(&self, _idx: usize) -> Result<Value> { Err(NaveMixError::Backend("Scenes are managed on the Yamaha desk.".into())) }

    fn fire_scene(&self, scene_index: usize) -> Result<Value> {
        let cmd = format!("ssrecall_ex scene_{:02}\n", scene_index + 1);
        let _ = self.send_rcp(&cmd);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.active_scene = Some(scene_index);
        for sc in &mut guard.scenes {
            sc.is_playing = sc.index == scene_index;
        }
        let name = guard.scenes.get(scene_index).map(|s| s.name.clone()).unwrap_or_else(|| format!("Scene {:03}", scene_index + 1));
        Ok(json!({ "scene_index": scene_index, "name": name }))
    }

    fn next_scene(&self) -> Result<Value> {
        let next = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (guard.active_scene.unwrap_or(0) + 1) % guard.scenes.len().max(1)
        };
        self.fire_scene(next)
    }

    fn transpose_scene(&self, _s: usize, _st: i32, _sk: Option<&[usize]>) -> Result<Value> {
        Err(NaveMixError::Backend("Transposing stems requires Ableton Live or Practice Rig.".into()))
    }
    fn import_audio(&self, _t: usize, _s: usize, _f: &str, _n: Option<&str>, _g: f64) -> Result<Value> {
        Err(NaveMixError::Backend("Importing stems requires Ableton Live or Practice Rig.".into()))
    }
    fn set_clip_gain(&self, _t: usize, _s: usize, _d: f64) -> Result<Value> {
        Err(NaveMixError::Backend("Clip gain requires Ableton Live or Practice Rig.".into()))
    }
    fn set_clip_active(&self, _t: usize, _s: usize, _o: bool) -> Result<Value> {
        Err(NaveMixError::Backend("Clip toggles require Ableton Live or Practice Rig.".into()))
    }
    fn delete_clip(&self, _t: usize, _s: usize) -> Result<Value> {
        Err(NaveMixError::Backend("Clip deletion requires Ableton Live or Practice Rig.".into()))
    }
    fn add_locator(&self, _tb: f64, _n: &str) -> Result<Value> {
        Err(NaveMixError::Backend("Locators require Ableton Live or Practice Rig.".into()))
    }
    fn jump_to_locator(&self, _l: usize) -> Result<Value> {
        Err(NaveMixError::Backend("Locators require Ableton Live or Practice Rig.".into()))
    }
    fn undo(&self) -> Result<Value> {
        Err(NaveMixError::Backend("Use the Yamaha console's Recall Undo button.".into()))
    }
}
