//! High-fidelity thread-safe SimulatedBackend for zero-DAW demos, development, and deterministic evals.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use serde_json::{Value, json};

use crate::audio::measure_file;
use crate::backends::SessionBackend;
use crate::eq::{EqBandUpdate, default_flat_eq, merge_eq};
use crate::error::{NaveMixError, Result};
use crate::models::{
    ClipInfo, DeviceState, EqFilterType, FolderKey, LiveMetersFrame, Locator, MasterState,
    MeterReading, MonitorMode, ReturnState, RoutingSide, SendLevel, SessionSnapshot, SongScene,
    TrackKind, TrackState, color_rgb, round_n,
};
use crate::parts::{classify_folder, default_keeps_key, folder_color};

pub fn stock_devices_map() -> BTreeMap<String, Vec<String>> {
    let mut m = BTreeMap::new();
    m.insert(
        "audio_effects".into(),
        vec![
            "EQ Eight",
            "Compressor",
            "Glue Compressor",
            "Reverb",
            "Hybrid Reverb",
            "Delay",
            "Echo",
            "Auto Filter",
            "Utility",
            "Limiter",
            "Multiband Dynamics",
            "Gate",
            "Saturator",
            "Chorus-Ensemble",
            "De-Esser",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
    );
    m.insert(
        "midi_effects".into(),
        vec!["Arpeggiator", "Chord", "Scale", "Velocity"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    );
    m.insert(
        "instruments".into(),
        vec!["Grand Piano", "Wavetable", "Drift", "Electric", "Simpler"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    );
    m
}

fn presets_for(device_name: &str) -> Vec<String> {
    let list: &[&str] = match device_name.trim().to_ascii_lowercase().as_str() {
        "eq eight" => &["Vocal Clarity", "Acoustic Warmth", "Low Cut 100Hz", "Drum Bus Punch"],
        "compressor" => &["Sustained Lead Vocal", "Gentle Vocal", "Acoustic Smooth", "Bass Tight", "Drum Glue"],
        "glue compressor" => &["Mastering - Subtle Glue", "Drum Bus Parallel", "Mix Bus Gentle"],
        "reverb" => &["Sanctuary Hall", "Warm Plate", "Large Worship Wash", "Short Room"],
        "hybrid reverb" => &["Shimmer Cathedral", "Warm Plate + Hall", "Intimate Room"],
        "delay" => &["Dotted Eighth Worship", "Quarter Note Slap", "Stereo Ping Pong"],
        "echo" => &["Analog Dotted Eighth", "Ambient Tape"],
        "limiter" => &["Ceiling -1dB", "Broadcast Safety"],
        "gate" => &["Vocal Mic Tight", "Tom Gate"],
        "de-esser" => &["Smooth Vocal Sibilance", "Crisp Lead"],
        _ => &[],
    };
    list.iter().map(|s| (*s).to_string()).collect()
}

fn default_device_macros(device_name: &str) -> BTreeMap<String, Value> {
    let mut m = BTreeMap::new();
    match device_name {
        "Reverb" => {
            m.insert("dry_wet_pct".into(), json!(25.0));
            m.insert("decay_s".into(), json!(2.4));
        }
        "Hybrid Reverb" => {
            m.insert("dry_wet_pct".into(), json!(28.0));
            m.insert("decay_s".into(), json!(3.2));
        }
        "Delay" => {
            m.insert("dry_wet_pct".into(), json!(22.0));
            m.insert("delay_sync".into(), json!("dotted 1/8"));
            m.insert("feedback_pct".into(), json!(35.0));
        }
        "Echo" => {
            m.insert("dry_wet_pct".into(), json!(20.0));
            m.insert("delay_sync".into(), json!("dotted 1/8"));
            m.insert("feedback_pct".into(), json!(38.0));
        }
        "Compressor" | "Glue Compressor" => {
            m.insert("intensity".into(), json!("gentle"));
        }
        _ => {}
    }
    m
}

fn default_sends(rev: f64, dly: f64) -> Vec<SendLevel> {
    vec![
        SendLevel {
            return_index: 0,
            return_name: "A-Reverb".into(),
            level_db: rev,
        },
        SendLevel {
            return_index: 1,
            return_name: "B-Delay".into(),
            level_db: dly,
        },
    ]
}

fn make_default_sunday_state() -> SessionSnapshot {
    let mut rev_macros = BTreeMap::new();
    rev_macros.insert("dry_wet_pct".into(), json!(100.0));
    rev_macros.insert("decay_s".into(), json!(2.8));

    let mut dly_macros = BTreeMap::new();
    dly_macros.insert("dry_wet_pct".into(), json!(100.0));
    dly_macros.insert("delay_sync".into(), json!("dotted 1/8"));
    dly_macros.insert("feedback_pct".into(), json!(38.0));

    let returns = vec![
        ReturnState {
            index: 0,
            letter: "A".into(),
            name: "A-Reverb".into(),
            color: "indigo".into(),
            volume_db: -3.0,
            pan: 0.0,
            mute: false,
            solo: false,
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            devices: vec![DeviceState {
                name: "Reverb".into(),
                preset: Some("Sanctuary Hall".into()),
                enabled: true,
                macros: rev_macros,
            }],
            eq: Some(merge_eq(
                None,
                &[
                    EqBandUpdate { band: 1, on: Some(true), filter_type: Some(EqFilterType::LowCut), freq_hz: Some(220.0), gain_db: None, q: None },
                    EqBandUpdate { band: 8, on: Some(true), filter_type: Some(EqFilterType::HighCut), freq_hz: Some(7500.0), gain_db: None, q: None },
                ],
                true,
            )),
            meter: MeterReading::default(),
        },
        ReturnState {
            index: 1,
            letter: "B".into(),
            name: "B-Delay".into(),
            color: "plum".into(),
            volume_db: -5.0,
            pan: 0.0,
            mute: false,
            solo: false,
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            devices: vec![DeviceState {
                name: "Delay".into(),
                preset: Some("Dotted Eighth Worship".into()),
                enabled: true,
                macros: dly_macros,
            }],
            eq: None,
            meter: MeterReading::default(),
        },
    ];

    let scenes = vec![
        SongScene {
            index: 0,
            name: "Way Maker".into(),
            bpm: Some(68.0),
            key: Some("E major".into()),
            transpose: Some(0),
            is_playing: false,
            sections: vec![("Intro".into(), 0.0), ("Verse 1".into(), 16.0), ("Chorus".into(), 48.0), ("Bridge".into(), 96.0)],
        },
        SongScene {
            index: 1,
            name: "Goodness of God".into(),
            bpm: Some(63.0),
            key: Some("A major".into()),
            transpose: Some(0),
            is_playing: false,
            sections: vec![("Intro".into(), 0.0), ("Verse 1".into(), 16.0), ("Chorus".into(), 48.0), ("Bridge".into(), 80.0)],
        },
        SongScene {
            index: 2,
            name: "Gratitude".into(),
            bpm: Some(78.0),
            key: Some("B major".into()),
            transpose: Some(0),
            is_playing: false,
            sections: vec![("Intro".into(), 0.0), ("Verse 1".into(), 16.0), ("Chorus".into(), 48.0), ("Bridge".into(), 96.0)],
        },
    ];

    let clips_for = |part: &str, loud: f64| -> Vec<ClipInfo> {
        scenes
            .iter()
            .map(|sc| ClipInfo {
                scene_index: sc.index,
                name: format!("{} - {part}", sc.name),
                file_path: None,
                length_sec: 240.0,
                gain_db: 0.0,
                active: true,
                pitch_semitones: 0,
                warped: false,
                is_playing: false,
                loud_dbfs: Some(loud),
            })
            .collect()
    };

    let coral = color_rgb("coral").unwrap_or(0xD95B5B);
    let cobalt = color_rgb("cobalt").unwrap_or(0x4669B8);
    let teal = color_rgb("teal").unwrap_or(0x359696);

    let tracks = vec![
        TrackState {
            index: 0,
            name: "Lead Vocal".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Vocals,
            color: "coral".into(),
            color_rgb: coral,
            volume_db: -8.5,
            pan: 0.0,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::In,
            input: RoutingSide { route_type: "Ext. In".into(), channel: "1".into() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            sends: default_sends(-14.0, -20.0),
            devices: vec![
                DeviceState { name: "EQ Eight".into(), preset: None, enabled: true, macros: BTreeMap::new() },
                DeviceState { name: "Compressor".into(), preset: Some("Gentle Vocal".into()), enabled: true, macros: default_device_macros("Compressor") },
            ],
            eq: Some(default_flat_eq()),
            clips: clips_for("Lead Vocal", -16.0),
            meter: MeterReading::default(),
            keeps_key: false,
            is_live_input: true,
        },
        TrackState {
            index: 1,
            name: "Pastor Mic".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Vocals,
            color: "coral".into(),
            color_rgb: coral,
            volume_db: -4.0,
            pan: 0.0,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::Off, // Realistic Sunday issue for demo/eval
            input: RoutingSide { route_type: "Ext. In".into(), channel: "2".into() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            sends: default_sends(-70.0, -70.0),
            devices: vec![
                DeviceState { name: "EQ Eight".into(), preset: None, enabled: true, macros: BTreeMap::new() },
                DeviceState { name: "Compressor".into(), preset: Some("Gentle Vocal".into()), enabled: true, macros: BTreeMap::new() },
            ],
            eq: Some(merge_eq(None, &[EqBandUpdate { band: 1, on: Some(true), filter_type: Some(EqFilterType::LowCut), freq_hz: Some(110.0), gain_db: None, q: None }], true)),
            clips: Vec::new(),
            meter: MeterReading::default(),
            keeps_key: true,
            is_live_input: true,
        },
        TrackState {
            index: 2,
            name: "BGVs".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Vocals,
            color: "coral".into(),
            color_rgb: coral,
            volume_db: -7.0,
            pan: 0.0,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::Off,
            input: RoutingSide { route_type: "No Input".into(), channel: String::new() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            sends: default_sends(-12.0, -24.0),
            devices: vec![DeviceState { name: "EQ Eight".into(), preset: None, enabled: true, macros: BTreeMap::new() }],
            eq: Some(merge_eq(None, &[EqBandUpdate { band: 1, on: Some(true), filter_type: Some(EqFilterType::LowCut), freq_hz: Some(120.0), gain_db: None, q: None }], true)),
            clips: clips_for("BGVs", -19.0),
            meter: MeterReading::default(),
            keeps_key: false,
            is_live_input: false,
        },
        TrackState {
            index: 3,
            name: "Acoustic".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Instruments,
            color: "cobalt".into(),
            color_rgb: cobalt,
            volume_db: -5.0,
            pan: -0.15,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::In,
            input: RoutingSide { route_type: "Ext. In".into(), channel: "3".into() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            sends: default_sends(-18.0, -70.0),
            devices: vec![
                DeviceState { name: "EQ Eight".into(), preset: None, enabled: true, macros: BTreeMap::new() },
                DeviceState { name: "Compressor".into(), preset: Some("Acoustic Smooth".into()), enabled: true, macros: BTreeMap::new() },
            ],
            // Deliberately harsh/hollow curve for demo & eval
            eq: Some(merge_eq(
                None,
                &[
                    EqBandUpdate { band: 1, on: Some(true), filter_type: Some(EqFilterType::LowCut), freq_hz: Some(90.0), gain_db: None, q: None },
                    EqBandUpdate { band: 3, on: Some(true), filter_type: Some(EqFilterType::Bell), freq_hz: Some(380.0), gain_db: Some(-14.0), q: Some(2.2) },
                    EqBandUpdate { band: 5, on: Some(true), filter_type: Some(EqFilterType::Bell), freq_hz: Some(2400.0), gain_db: Some(8.0), q: Some(4.8) },
                ],
                true,
            )),
            clips: clips_for("Acoustic", -17.0),
            meter: MeterReading::default(),
            keeps_key: false,
            is_live_input: true,
        },
        TrackState {
            index: 4,
            name: "Electric".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Instruments,
            color: "cobalt".into(),
            color_rgb: cobalt,
            volume_db: -5.5,
            pan: 0.2,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::Off,
            input: RoutingSide { route_type: "No Input".into(), channel: String::new() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            sends: default_sends(-16.0, -18.0),
            devices: vec![DeviceState { name: "EQ Eight".into(), preset: None, enabled: true, macros: BTreeMap::new() }],
            eq: Some(merge_eq(None, &[EqBandUpdate { band: 1, on: Some(true), filter_type: Some(EqFilterType::LowCut), freq_hz: Some(100.0), gain_db: None, q: None }], true)),
            clips: clips_for("Electric", -17.5),
            meter: MeterReading::default(),
            keeps_key: false,
            is_live_input: false,
        },
        TrackState {
            index: 5,
            name: "Keys".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Instruments,
            color: "cobalt".into(),
            color_rgb: cobalt,
            volume_db: -6.0,
            pan: 0.0,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::Off,
            input: RoutingSide { route_type: "No Input".into(), channel: String::new() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            sends: default_sends(-14.0, -70.0),
            devices: vec![DeviceState { name: "EQ Eight".into(), preset: None, enabled: true, macros: BTreeMap::new() }],
            eq: Some(default_flat_eq()),
            clips: clips_for("Keys", -18.5),
            meter: MeterReading::default(),
            keeps_key: false,
            is_live_input: false,
        },
        TrackState {
            index: 6,
            name: "Bass".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Instruments,
            color: "cobalt".into(),
            color_rgb: cobalt,
            volume_db: -4.5,
            pan: 0.0,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::Off,
            input: RoutingSide { route_type: "No Input".into(), channel: String::new() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            sends: default_sends(-70.0, -70.0),
            devices: vec![
                DeviceState { name: "EQ Eight".into(), preset: None, enabled: true, macros: BTreeMap::new() },
                DeviceState { name: "Compressor".into(), preset: Some("Bass Tight".into()), enabled: true, macros: BTreeMap::new() },
            ],
            eq: Some(merge_eq(None, &[EqBandUpdate { band: 1, on: Some(true), filter_type: Some(EqFilterType::LowCut), freq_hz: Some(35.0), gain_db: None, q: None }], true)),
            clips: clips_for("Bass", -16.0),
            meter: MeterReading::default(),
            keeps_key: false,
            is_live_input: false,
        },
        TrackState {
            index: 7,
            name: "Drums".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Instruments,
            color: "cobalt".into(),
            color_rgb: cobalt,
            volume_db: -4.0,
            pan: 0.0,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::Off,
            input: RoutingSide { route_type: "No Input".into(), channel: String::new() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            sends: default_sends(-26.0, -70.0),
            devices: vec![
                DeviceState { name: "EQ Eight".into(), preset: None, enabled: true, macros: BTreeMap::new() },
                DeviceState { name: "Glue Compressor".into(), preset: Some("Drum Bus Parallel".into()), enabled: true, macros: BTreeMap::new() },
            ],
            eq: Some(merge_eq(None, &[EqBandUpdate { band: 1, on: Some(true), filter_type: Some(EqFilterType::LowCut), freq_hz: Some(30.0), gain_db: None, q: None }], true)),
            clips: clips_for("Drums", -15.5),
            meter: MeterReading::default(),
            keeps_key: true,
            is_live_input: false,
        },
        TrackState {
            index: 8,
            name: "Click".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Playback,
            color: "teal".into(),
            color_rgb: teal,
            volume_db: -6.0,
            pan: 0.0,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::Off,
            input: RoutingSide { route_type: "No Input".into(), channel: String::new() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() }, // Intentional Sunday bug
            sends: default_sends(-70.0, -70.0),
            devices: Vec::new(),
            eq: None,
            clips: clips_for("Click", -14.0),
            meter: MeterReading::default(),
            keeps_key: true,
            is_live_input: false,
        },
        TrackState {
            index: 9,
            name: "Guide".into(),
            kind: TrackKind::Audio,
            folder: FolderKey::Playback,
            color: "teal".into(),
            color_rgb: teal,
            volume_db: -6.0,
            pan: 0.0,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::Off,
            input: RoutingSide { route_type: "No Input".into(), channel: String::new() },
            output: RoutingSide { route_type: "Ext. Out".into(), channel: "3/4 (Band IEM)".into() },
            sends: default_sends(-70.0, -70.0),
            devices: Vec::new(),
            eq: None,
            clips: clips_for("Guide", -16.0),
            meter: MeterReading::default(),
            keeps_key: true,
            is_live_input: false,
        },
    ];

    SessionSnapshot {
        backend: "simulated".into(),
        connected: true,
        backend_error: None,
        tempo: 68.0,
        time_sig_num: 4,
        time_sig_den: 4,
        is_playing: false,
        active_scene_index: Some(0),
        tracks,
        returns,
        master: MasterState::default(),
        scenes,
        locators: vec![
            Locator { index: 0, name: "Intro".into(), time_beats: 0.0 },
            Locator { index: 1, name: "Verse 1".into(), time_beats: 16.0 },
            Locator { index: 2, name: "Chorus".into(), time_beats: 48.0 },
        ],
        available_inputs: vec!["1", "2", "3", "4", "5", "6", "7", "8", "1/2", "3/4", "5/6", "7/8"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        available_outputs: vec!["1/2 (Main)", "3/4 (Band IEM)", "5/6 (Drummer Click)", "7/8 (Stream)"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        stock_devices: stock_devices_map(),
    }
}

struct Inner {
    state: SessionSnapshot,
    undo_stack: Vec<SessionSnapshot>,
    meter_acc: HashMap<String, Vec<f64>>,
    started_at: Instant,
}

impl Inner {
    fn push_undo(&mut self) {
        self.undo_stack.push(self.state.clone());
        if self.undo_stack.len() > 40 {
            self.undo_stack.remove(0);
        }
    }

    fn reindex(&mut self) {
        for (i, tr) in self.state.tracks.iter_mut().enumerate() {
            tr.index = i;
        }
        for (i, ret) in self.state.returns.iter_mut().enumerate() {
            ret.index = i;
            ret.letter = ((b'A' + (i as u8)) as char).to_string();
        }
        for (i, sc) in self.state.scenes.iter_mut().enumerate() {
            sc.index = i;
        }
        self.state.locators.sort_by(|a, b| a.time_beats.total_cmp(&b.time_beats));
        for (i, loc) in self.state.locators.iter_mut().enumerate() {
            loc.index = i;
        }
    }

    fn compute_meters(&mut self) {
        let now = self.started_at.elapsed().as_secs_f64();
        let any_solo = self.state.tracks.iter().any(|t| t.solo) || self.state.returns.iter().any(|r| r.solo);
        let active_scene = self.state.active_scene_index;
        let is_playing = self.state.is_playing;
        let mut master_power = 0.0_f64;
        let mut return_powers = vec![0.0_f64; self.state.returns.len()];

        for (idx, tr) in self.state.tracks.iter_mut().enumerate() {
            let audible = !tr.mute && (!any_solo || tr.solo);
            let mut source_db: Option<f64> = None;

            if is_playing
                && let Some(sc_idx) = active_scene
                && let Some(clip) = tr.clips.iter().find(|c| c.scene_index == sc_idx && c.active)
            {
                let base = clip.loud_dbfs.unwrap_or(-18.0);
                source_db = Some(base + clip.gain_db);
            } else if tr.input.route_type == "Ext. In" && (tr.monitoring == MonitorMode::In || tr.record_arm) {
                source_db = Some(-30.0);
            }

            if audible && let Some(sdb) = source_db && tr.volume_db > -69.5 {
                let idxf = idx as f64;
                let wobble = 2.8 * (now * (2.7 + idxf * 0.63) + idxf * 1.3).sin()
                    + 1.4 * (now * 6.1 + idxf).cos();
                let post_db = sdb + tr.volume_db + wobble;
                let norm = ((post_db + 54.0) / 54.0).clamp(0.0, 1.05);
                tr.meter = MeterReading {
                    peak: round_n(norm.min(1.0), 3),
                    average: round_n((norm * 0.78).min(1.0), 3),
                    clipping: post_db >= -0.3,
                };
                let lin_p = 10_f64.powf(post_db / 10.0);
                if tr.output.route_type == "Master" {
                    master_power += lin_p;
                }
                for s in &tr.sends {
                    if s.level_db > -69.5 && s.return_index < return_powers.len() {
                        return_powers[s.return_index] += lin_p * 10_f64.powf(s.level_db / 10.0);
                    }
                }
            } else {
                tr.meter = MeterReading::default();
            }

            let acc = self.meter_acc.entry(format!("t:{}", tr.name)).or_default();
            acc.push(tr.meter.peak);
            if acc.len() > 256 {
                acc.remove(0);
            }
        }

        for (r_idx, ret) in self.state.returns.iter_mut().enumerate() {
            let audible = !ret.mute && (!any_solo || ret.solo);
            let rp = return_powers[r_idx];
            if audible && rp > 1e-9 && ret.volume_db > -69.5 {
                let rdb = 10.0 * rp.log10() + ret.volume_db;
                let norm = ((rdb + 54.0) / 54.0).clamp(0.0, 1.05);
                ret.meter = MeterReading {
                    peak: round_n(norm.min(1.0), 3),
                    average: round_n((norm * 0.82).min(1.0), 3),
                    clipping: rdb >= -0.3,
                };
                if ret.output.route_type == "Master" {
                    master_power += 10_f64.powf(rdb / 10.0);
                }
            } else {
                ret.meter = MeterReading::default();
            }
            let acc = self.meter_acc.entry(format!("r:{}", ret.name)).or_default();
            acc.push(ret.meter.peak);
            if acc.len() > 256 {
                acc.remove(0);
            }
        }

        if master_power > 1e-9 {
            let mdb = 10.0 * master_power.log10() + self.state.master.volume_db;
            let norm = ((mdb + 54.0) / 54.0).clamp(0.0, 1.05);
            self.state.master.meter = MeterReading {
                peak: round_n(norm.min(1.0), 3),
                average: round_n((norm * 0.8).min(1.0), 3),
                clipping: mdb >= -0.3,
            };
        } else {
            self.state.master.meter = MeterReading::default();
        }
        let macc = self.meter_acc.entry("master".into()).or_default();
        macc.push(self.state.master.meter.peak);
        if macc.len() > 256 {
            macc.remove(0);
        }
    }

    fn canonical_device_name(device_name: &str) -> Result<String> {
        let low = device_name.trim().to_ascii_lowercase();
        for group in stock_devices_map().values() {
            for name in group {
                if name.to_ascii_lowercase() == low {
                    return Ok(name.clone());
                }
            }
        }
        Err(NaveMixError::Backend(format!(
            "No stock device named \"{device_name}\"."
        )))
    }
}

pub struct SimulatedBackend {
    inner: Mutex<Inner>,
}

impl SimulatedBackend {
    pub fn new() -> Self {
        Self::with_channels(10)
    }

    // Build large practice sessions without adding hundreds of undo snapshots.
    pub fn with_channels(channels: usize) -> Self {
        let mut state = make_default_sunday_state();
        for index in state.tracks.len()..channels.min(512) {
            Self::append_track(&mut state, &format!("Channel {}", index + 1), TrackKind::Audio);
        }
        Self {
            inner: Mutex::new(Inner {
                state,
                undo_stack: Vec::new(),
                meter_acc: HashMap::new(),
                started_at: Instant::now(),
            }),
        }
    }

    fn append_track(state: &mut SessionSnapshot, name: &str, kind: TrackKind) -> usize {
        let folder = classify_folder(name);
        let cname = folder_color(folder);
        let sends = state
            .returns
            .iter()
            .map(|r| SendLevel {
                return_index: r.index,
                return_name: r.name.clone(),
                level_db: -70.0,
            })
            .collect();
        let idx = state.tracks.len();
        state.tracks.push(TrackState {
            index: idx,
            name: name.to_string(),
            kind,
            folder,
            color: cname.to_string(),
            color_rgb: color_rgb(cname).unwrap_or(0x737B87),
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            record_arm: false,
            monitoring: MonitorMode::Off,
            input: RoutingSide { route_type: "No Input".into(), channel: String::new() },
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            sends,
            devices: Vec::new(),
            eq: None,
            clips: Vec::new(),
            meter: MeterReading::default(),
            keeps_key: default_keeps_key(name),
            is_live_input: false,
        });
        idx
    }

    pub fn new_empty() -> Self {
        let mut state = make_default_sunday_state();
        state.tracks.clear();
        state.scenes.clear();
        state.locators.clear();
        state.active_scene_index = None;
        Self {
            inner: Mutex::new(Inner {
                state,
                undo_stack: Vec::new(),
                meter_acc: HashMap::new(),
                started_at: Instant::now(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Default for SimulatedBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionBackend for SimulatedBackend {
    fn name(&self) -> &'static str {
        "simulated"
    }

    fn ping(&self) -> bool {
        true
    }

    fn snapshot(&self) -> SessionSnapshot {
        let mut g = self.lock();
        g.compute_meters();
        g.state.clone()
    }

    fn live_meters(&self) -> LiveMetersFrame {
        let mut g = self.lock();
        g.compute_meters();
        LiveMetersFrame {
            fresh: true,
            tracks: Some(g.state.tracks.iter().map(|t| t.meter).collect()),
            returns: Some(g.state.returns.iter().map(|r| r.meter).collect()),
            master: Some(g.state.master.meter),
            audio_inputs: None,
        }
    }

    fn reset_meters(&self) -> Result<()> {
        self.lock().meter_acc.clear();
        Ok(())
    }

    fn get_meters(&self) -> Result<Value> {
        let mut g = self.lock();
        g.compute_meters();
        let mut rows = Vec::new();
        for tr in &g.state.tracks {
            let samples = g.meter_acc.get(&format!("t:{}", tr.name));
            let peak = samples
                .and_then(|s| s.iter().copied().reduce(f64::max))
                .unwrap_or(tr.meter.peak);
            let avg = samples
                .map(|s| s.iter().sum::<f64>() / s.len().max(1) as f64)
                .unwrap_or(tr.meter.average);
            rows.push(json!({
                "kind": "track",
                "index": tr.index,
                "name": tr.name,
                "peak": round_n(peak, 3),
                "average": round_n(avg, 3),
                "clipping": tr.meter.clipping,
            }));
        }
        for ret in &g.state.returns {
            let samples = g.meter_acc.get(&format!("r:{}", ret.name));
            let peak = samples
                .and_then(|s| s.iter().copied().reduce(f64::max))
                .unwrap_or(ret.meter.peak);
            let avg = samples
                .map(|s| s.iter().sum::<f64>() / s.len().max(1) as f64)
                .unwrap_or(ret.meter.average);
            rows.push(json!({
                "kind": "return",
                "index": ret.index,
                "name": ret.name,
                "peak": round_n(peak, 3),
                "average": round_n(avg, 3),
                "clipping": ret.meter.clipping,
            }));
        }
        rows.push(json!({
            "kind": "master",
            "index": 0,
            "name": "Master",
            "peak": round_n(g.state.master.meter.peak, 3),
            "average": round_n(g.state.master.meter.average, 3),
            "clipping": g.state.master.meter.clipping,
        }));
        Ok(json!({ "tracks": rows }))
    }

    fn create_track(&self, name: &str, kind: TrackKind) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let idx = Self::append_track(&mut g.state, name, kind);
        Ok(json!({ "index": idx, "name": name }))
    }

    fn create_return(&self, name: &str) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let idx = g.state.returns.len();
        let letter = ((b'A' + (idx as u8)) as char).to_string();
        let prefix = format!("{letter}-");
        let full_name = if name.starts_with(&prefix) {
            name.to_string()
        } else {
            format!("{prefix}{name}")
        };
        g.state.returns.push(ReturnState {
            index: idx,
            letter,
            name: full_name.clone(),
            color: "indigo".into(),
            volume_db: -4.0,
            pan: 0.0,
            mute: false,
            solo: false,
            output: RoutingSide { route_type: "Master".into(), channel: String::new() },
            devices: Vec::new(),
            eq: None,
            meter: MeterReading::default(),
        });
        for tr in &mut g.state.tracks {
            tr.sends.push(SendLevel {
                return_index: idx,
                return_name: full_name.clone(),
                level_db: -70.0,
            });
        }
        Ok(json!({ "index": idx, "name": full_name }))
    }

    fn rename_track(&self, track_index: usize, new_name: &str, is_return: bool) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            let old = std::mem::replace(&mut ret.name, new_name.to_string());
            for tr in &mut g.state.tracks {
                for s in &mut tr.sends {
                    if s.return_index == track_index {
                        s.return_name = new_name.to_string();
                    }
                }
            }
            Ok(json!({ "index": track_index, "old_name": old, "name": new_name }))
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            let old = std::mem::replace(&mut tr.name, new_name.to_string());
            Ok(json!({ "index": track_index, "old_name": old, "name": new_name }))
        }
    }

    fn delete_track(&self, track_index: usize, is_return: bool) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let name = if is_return {
            if track_index >= g.state.returns.len() {
                return Err(NaveMixError::Backend(format!("No return at position {}.", track_index + 1)));
            }
            let removed = g.state.returns.remove(track_index);
            for tr in &mut g.state.tracks {
                tr.sends.retain(|s| s.return_index != track_index);
                for (i, s) in tr.sends.iter_mut().enumerate() {
                    s.return_index = i;
                }
            }
            removed.name
        } else {
            if track_index >= g.state.tracks.len() {
                return Err(NaveMixError::Backend(format!("No track at position {}.", track_index + 1)));
            }
            g.state.tracks.remove(track_index).name
        };
        g.reindex();
        Ok(json!({ "index": track_index, "name": name }))
    }

    fn set_track_color(&self, track_index: usize, color_name: &str, is_return: bool) -> Result<Value> {
        let rgb = color_rgb(color_name)
            .ok_or_else(|| NaveMixError::Backend(format!("Unknown color '{color_name}'.")))?;
        let mut g = self.lock();
        g.push_undo();
        if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            ret.color = color_name.to_string();
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            tr.color = color_name.to_string();
            tr.color_rgb = rgb;
        }
        Ok(json!({ "index": track_index, "color": color_name }))
    }

    fn set_volume(&self, track_index: usize, db: f64, is_return: bool) -> Result<Value> {
        let clamped = round_n(db.clamp(-70.0, 6.0), 2);
        let mut g = self.lock();
        g.push_undo();
        if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            ret.volume_db = clamped;
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            tr.volume_db = clamped;
        }
        Ok(json!({ "volume_db": clamped }))
    }

    fn set_pan(&self, track_index: usize, pan: f64, is_return: bool) -> Result<Value> {
        let clamped = round_n(pan.clamp(-1.0, 1.0), 3);
        let mut g = self.lock();
        g.push_undo();
        if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            ret.pan = clamped;
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            tr.pan = clamped;
        }
        Ok(json!({ "pan": clamped }))
    }

    fn set_mute(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            ret.mute = on;
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            tr.mute = on;
        }
        Ok(json!({ "mute": on }))
    }

    fn set_solo(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            ret.solo = on;
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            tr.solo = on;
        }
        Ok(json!({ "solo": on }))
    }

    fn set_send(&self, track_index: usize, return_index: usize, db: f64, is_return: bool) -> Result<Value> {
        if is_return {
            return Err(NaveMixError::Backend("Shared effect tracks don't send to other effects here.".into()));
        }
        let clamped = round_n(db.clamp(-70.0, 6.0), 2);
        let mut g = self.lock();
        g.push_undo();
        let tr = g
            .state
            .tracks
            .get_mut(track_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
        let send = tr
            .sends
            .get_mut(return_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No shared effect at slot {}.", return_index + 1)))?;
        send.level_db = clamped;
        Ok(json!({ "level_db": clamped }))
    }

    fn set_record_arm(&self, track_index: usize, on: bool) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let tr = g
            .state
            .tracks
            .get_mut(track_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
        tr.record_arm = on;
        Ok(json!({ "record_arm": on }))
    }

    fn set_monitoring(&self, track_index: usize, mode: MonitorMode) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let tr = g
            .state
            .tracks
            .get_mut(track_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
        tr.monitoring = mode;
        Ok(json!({ "monitoring": mode.as_str() }))
    }

    fn set_input(&self, track_index: usize, input_type: &str, channel: &str) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let tr = g
            .state
            .tracks
            .get_mut(track_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
        tr.input = RoutingSide {
            route_type: input_type.to_string(),
            channel: channel.to_string(),
        };
        tr.is_live_input = input_type == "Ext. In";
        Ok(json!({ "input": tr.input }))
    }

    fn set_output(&self, track_index: usize, output_type: &str, channel: &str, is_return: bool) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let side = RoutingSide {
            route_type: output_type.to_string(),
            channel: channel.to_string(),
        };
        if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            ret.output = side.clone();
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            tr.output = side.clone();
        }
        Ok(json!({ "output": side }))
    }

    fn list_presets(&self, device_name: &str) -> Result<Vec<String>> {
        Ok(presets_for(device_name))
    }

    fn load_device(
        &self,
        track_index: usize,
        device_name: &str,
        preset: Option<&str>,
        is_return: bool,
    ) -> Result<Value> {
        let canon = Inner::canonical_device_name(device_name)?;
        let mut actual_preset: Option<String> = None;
        let mut note = String::new();
        if let Some(p) = preset.filter(|s| !s.trim().is_empty()) {
            let avail = presets_for(&canon);
            if let Some(m) = avail.into_iter().find(|a| a.eq_ignore_ascii_case(p.trim())) {
                actual_preset = Some(m);
            } else {
                note = format!("preset \"{p}\" not found, used default");
            }
        }
        let dev = DeviceState {
            name: canon.clone(),
            preset: actual_preset.clone(),
            enabled: true,
            macros: default_device_macros(&canon),
        };
        let mut g = self.lock();
        g.push_undo();
        if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            ret.devices.push(dev);
            if canon == "EQ Eight" && ret.eq.is_none() {
                ret.eq = Some(default_flat_eq());
            }
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            tr.devices.push(dev);
            if canon == "EQ Eight" && tr.eq.is_none() {
                tr.eq = Some(default_flat_eq());
            }
        }
        Ok(json!({ "device": canon, "preset": actual_preset, "note": note }))
    }

    fn remove_device(&self, track_index: usize, device_name: &str, is_return: bool) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let low = device_name.trim().to_ascii_lowercase();
        let (devices, eq_slot, strip_name) = if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            (&mut ret.devices, &mut ret.eq, ret.name.clone())
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            (&mut tr.devices, &mut tr.eq, tr.name.clone())
        };
        if let Some(pos) = devices.iter().rposition(|d| d.name.to_ascii_lowercase() == low) {
            let removed = devices.remove(pos);
            if removed.name == "EQ Eight" && !devices.iter().any(|d| d.name == "EQ Eight") {
                *eq_slot = None;
            }
            return Ok(json!({ "removed": removed.name }));
        }
        let have: Vec<String> = devices.iter().map(|d| d.name.clone()).collect();
        Err(NaveMixError::Backend(format!(
            "No \"{device_name}\" on \"{strip_name}\" (has: {}).",
            if have.is_empty() { "none".into() } else { have.join(", ") }
        )))
    }

    fn set_effect_macro(
        &self,
        track_index: usize,
        device_name: &str,
        macro_name: &str,
        value: Value,
        is_return: bool,
    ) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let low = device_name.trim().to_ascii_lowercase();
        let (devices, strip_name) = if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            (&mut ret.devices, ret.name.clone())
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            (&mut tr.devices, tr.name.clone())
        };
        let dev = devices
            .iter_mut()
            .rev()
            .find(|d| d.name.to_ascii_lowercase() == low)
            .ok_or_else(|| NaveMixError::Backend(format!("No \"{device_name}\" loaded on \"{strip_name}\".")))?;
        dev.macros.insert(macro_name.to_string(), value.clone());
        Ok(json!({ "device": dev.name, "macro": macro_name, "value": value }))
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
        let mut g = self.lock();
        g.push_undo();
        let (devices, eq_slot) = if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            (&mut ret.devices, &mut ret.eq)
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            (&mut tr.devices, &mut tr.eq)
        };
        if !devices.iter().any(|d| d.name == "EQ Eight") {
            devices.insert(
                0,
                DeviceState {
                    name: "EQ Eight".into(),
                    preset: None,
                    enabled: true,
                    macros: BTreeMap::new(),
                },
            );
        }
        let merged = merge_eq(
            eq_slot.as_ref(),
            &[EqBandUpdate { band, on, filter_type, freq_hz, gain_db, q }],
            false,
        );
        let b_out = merged
            .bands
            .iter()
            .find(|b| b.band == band)
            .cloned();
        *eq_slot = Some(merged);
        Ok(serde_json::to_value(b_out).unwrap_or(Value::Null))
    }

    fn reset_eq(&self, track_index: usize, is_return: bool) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let (devices, eq_slot) = if is_return {
            let ret = g
                .state
                .returns
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No return at position {}.", track_index + 1)))?;
            (&mut ret.devices, &mut ret.eq)
        } else {
            let tr = g
                .state
                .tracks
                .get_mut(track_index)
                .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
            (&mut tr.devices, &mut tr.eq)
        };
        if !devices.iter().any(|d| d.name == "EQ Eight") {
            devices.insert(
                0,
                DeviceState {
                    name: "EQ Eight".into(),
                    preset: None,
                    enabled: true,
                    macros: BTreeMap::new(),
                },
            );
        }
        let flat = default_flat_eq();
        *eq_slot = Some(flat.clone());
        Ok(json!({ "eq": flat }))
    }

    fn set_tempo(&self, bpm: f64) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        g.state.tempo = round_n(bpm.clamp(20.0, 300.0), 1);
        Ok(json!({ "tempo": g.state.tempo }))
    }

    fn play(&self) -> Result<Value> {
        let mut g = self.lock();
        g.state.is_playing = true;
        if g.state.active_scene_index.is_none() && !g.state.scenes.is_empty() {
            g.state.active_scene_index = Some(0);
            g.state.scenes[0].is_playing = true;
        }
        Ok(json!({ "is_playing": true }))
    }

    fn stop(&self) -> Result<Value> {
        let mut g = self.lock();
        g.state.is_playing = false;
        for sc in &mut g.state.scenes {
            sc.is_playing = false;
        }
        for tr in &mut g.state.tracks {
            for c in &mut tr.clips {
                c.is_playing = false;
            }
        }
        Ok(json!({ "is_playing": false }))
    }

    fn create_scene(&self, name: &str, bpm: Option<f64>, index: Option<usize>) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let target = index
            .map(|i| i.min(g.state.scenes.len()))
            .unwrap_or(g.state.scenes.len());
        for tr in &mut g.state.tracks {
            for c in &mut tr.clips {
                if c.scene_index >= target {
                    c.scene_index += 1;
                }
            }
        }
        let sc = SongScene {
            index: target,
            name: name.to_string(),
            bpm: bpm.map(|b| round_n(b.clamp(20.0, 300.0), 1)),
            key: None,
            transpose: Some(0),
            is_playing: false,
            sections: Vec::new(),
        };
        g.state.scenes.insert(target, sc.clone());
        g.reindex();
        Ok(serde_json::to_value(sc).unwrap_or(Value::Null))
    }

    fn move_scene(&self, scene_index: usize, to_index: usize) -> Result<Value> {
        let mut g = self.lock();
        let n = g.state.scenes.len();
        if scene_index >= n || to_index >= n {
            return Err(NaveMixError::Backend("Song position is out of range.".into()));
        }
        g.push_undo();
        let sc = g.state.scenes.remove(scene_index);
        g.state.scenes.insert(to_index, sc);
        for tr in &mut g.state.tracks {
            for c in &mut tr.clips {
                if c.scene_index == scene_index {
                    c.scene_index = to_index;
                } else if scene_index < c.scene_index && c.scene_index <= to_index {
                    c.scene_index -= 1;
                } else if to_index <= c.scene_index && c.scene_index < scene_index {
                    c.scene_index += 1;
                }
            }
        }
        g.reindex();
        Ok(serde_json::to_value(&g.state.scenes[to_index]).unwrap_or(Value::Null))
    }

    fn update_scene(
        &self,
        scene_index: usize,
        name: Option<&str>,
        bpm: Option<f64>,
        key: Option<&str>,
    ) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let sc = g
            .state
            .scenes
            .get_mut(scene_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No song at slot {}.", scene_index + 1)))?;
        if let Some(n) = name {
            sc.name = n.to_string();
        }
        if let Some(b) = bpm {
            sc.bpm = Some(round_n(b.clamp(20.0, 300.0), 1));
        }
        if let Some(k) = key {
            sc.key = Some(k.to_string());
        }
        Ok(serde_json::to_value(sc.clone()).unwrap_or(Value::Null))
    }

    fn delete_scene(&self, scene_index: usize) -> Result<Value> {
        let mut g = self.lock();
        if scene_index >= g.state.scenes.len() {
            return Err(NaveMixError::Backend(format!("No song at slot {}.", scene_index + 1)));
        }
        g.push_undo();
        let removed = g.state.scenes.remove(scene_index);
        for tr in &mut g.state.tracks {
            tr.clips.retain(|c| c.scene_index != scene_index);
            for c in &mut tr.clips {
                if c.scene_index > scene_index {
                    c.scene_index -= 1;
                }
            }
        }
        if g.state.active_scene_index == Some(scene_index) {
            g.state.active_scene_index = if g.state.scenes.is_empty() { None } else { Some(0) };
        }
        g.reindex();
        Ok(json!({ "deleted": removed.name }))
    }

    fn fire_scene(&self, scene_index: usize) -> Result<Value> {
        let mut g = self.lock();
        if scene_index >= g.state.scenes.len() {
            return Err(NaveMixError::Backend(format!("No song at slot {}.", scene_index + 1)));
        }
        let sc_name = g.state.scenes[scene_index].name.clone();
        let sc_bpm = g.state.scenes[scene_index].bpm;
        g.state.active_scene_index = Some(scene_index);
        g.state.is_playing = true;
        if let Some(b) = sc_bpm {
            g.state.tempo = b;
        }
        for s in &mut g.state.scenes {
            s.is_playing = s.index == scene_index;
        }
        for tr in &mut g.state.tracks {
            for c in &mut tr.clips {
                c.is_playing = c.scene_index == scene_index && c.active;
            }
        }
        Ok(json!({ "scene_index": scene_index, "name": sc_name, "tempo": g.state.tempo }))
    }

    fn next_scene(&self) -> Result<Value> {
        let next_idx = {
            let g = self.lock();
            if g.state.scenes.is_empty() {
                return Err(NaveMixError::Backend("There are no songs in the set yet.".into()));
            }
            match g.state.active_scene_index {
                Some(cur) => (cur + 1) % g.state.scenes.len(),
                None => 0,
            }
        };
        self.fire_scene(next_idx)
    }

    fn transpose_scene(
        &self,
        scene_index: usize,
        semitones: i32,
        skip_tracks: Option<&[usize]>,
    ) -> Result<Value> {
        if !(-12..=12).contains(&semitones) {
            return Err(NaveMixError::Backend("Transpose must be between -12 and +12 semitones.".into()));
        }
        let mut g = self.lock();
        if scene_index >= g.state.scenes.len() {
            return Err(NaveMixError::Backend(format!("No song at slot {}.", scene_index + 1)));
        }
        g.push_undo();
        let skip: HashSet<usize> = skip_tracks.unwrap_or(&[]).iter().copied().collect();
        let mut shifted = 0usize;
        let mut kept = 0usize;

        for tr in &mut g.state.tracks {
            if let Some(clip) = tr.clips.iter_mut().find(|c| c.scene_index == scene_index) {
                if skip.contains(&tr.index) || tr.keeps_key {
                    clip.pitch_semitones = 0;
                    clip.warped = false;
                    kept += 1;
                } else {
                    clip.pitch_semitones = semitones;
                    clip.warped = semitones != 0;
                    shifted += 1;
                }
            }
        }
        if shifted == 0 && kept == 0 {
            let sname = g.state.scenes[scene_index].name.clone();
            return Err(NaveMixError::Backend(format!(
                "\"{sname}\" has no audio clips to transpose."
            )));
        }
        g.state.scenes[scene_index].transpose = Some(semitones);
        let sname = g.state.scenes[scene_index].name.clone();
        Ok(json!({ "scene": sname, "semitones": semitones, "clips": shifted, "kept": kept }))
    }

    fn import_audio(
        &self,
        track_index: usize,
        scene_index: usize,
        file_path: &str,
        name: Option<&str>,
        gain_db: f64,
    ) -> Result<Value> {
        let mut g = self.lock();
        if scene_index >= g.state.scenes.len() {
            return Err(NaveMixError::Backend(format!("No song at slot {}.", scene_index + 1)));
        }
        let scene_name = g.state.scenes[scene_index].name.clone();
        let tr = g
            .state
            .tracks
            .get_mut(track_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
        if tr.clips.iter().any(|c| c.scene_index == scene_index) {
            return Err(NaveMixError::Backend(format!(
                "\"{}\" already has a clip in \"{scene_name}\".",
                tr.name
            )));
        }
        let p = Path::new(file_path);
        let mut secs = 180.0;
        let mut loud = -18.0;
        if p.exists() {
            let m = measure_file(p, None);
            if m.measured {
                secs = m.seconds;
                if let Some(lp) = m.loud_p90_dbfs {
                    loud = lp;
                }
            }
        }
        let clip_name = name
            .map(str::to_string)
            .unwrap_or_else(|| p.file_stem().and_then(|s| s.to_str()).unwrap_or("Clip").to_string());
        let clip = ClipInfo {
            scene_index,
            name: clip_name,
            file_path: Some(file_path.to_string()),
            length_sec: secs,
            gain_db: round_n(gain_db.clamp(-70.0, 24.0), 2),
            active: true,
            pitch_semitones: 0,
            warped: false,
            is_playing: false,
            loud_dbfs: Some(loud),
        };
        g.push_undo();
        g.state.tracks[track_index].clips.push(clip.clone());
        Ok(serde_json::to_value(clip).unwrap_or(Value::Null))
    }

    fn set_clip_gain(&self, track_index: usize, scene_index: usize, db: f64) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let tr = g
            .state
            .tracks
            .get_mut(track_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
        let clip = tr
            .clips
            .iter_mut()
            .find(|c| c.scene_index == scene_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No clip on \"{}\" for that song.", tr.name)))?;
        clip.gain_db = round_n(db.clamp(-70.0, 24.0), 2);
        Ok(json!({ "gain_db": clip.gain_db }))
    }

    fn set_clip_active(&self, track_index: usize, scene_index: usize, on: bool) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let tr = g
            .state
            .tracks
            .get_mut(track_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
        let clip = tr
            .clips
            .iter_mut()
            .find(|c| c.scene_index == scene_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No clip on \"{}\" for that song.", tr.name)))?;
        clip.active = on;
        Ok(json!({ "active": on }))
    }

    fn delete_clip(&self, track_index: usize, scene_index: usize) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let tr = g
            .state
            .tracks
            .get_mut(track_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No track at position {}.", track_index + 1)))?;
        let before = tr.clips.len();
        tr.clips.retain(|c| c.scene_index != scene_index);
        if tr.clips.len() == before {
            return Err(NaveMixError::Backend(format!("No clip on \"{}\" for that song.", tr.name)));
        }
        Ok(json!({ "deleted": true }))
    }

    fn add_locator(&self, time_beats: f64, name: &str) -> Result<Value> {
        let mut g = self.lock();
        g.push_undo();
        let loc = Locator {
            index: g.state.locators.len(),
            name: name.to_string(),
            time_beats,
        };
        g.state.locators.push(loc.clone());
        g.reindex();
        Ok(serde_json::to_value(loc).unwrap_or(Value::Null))
    }

    fn jump_to_locator(&self, locator_index: usize) -> Result<Value> {
        let g = self.lock();
        let loc = g
            .state
            .locators
            .get(locator_index)
            .ok_or_else(|| NaveMixError::Backend(format!("No section marker at {}.", locator_index + 1)))?;
        Ok(serde_json::to_value(loc).unwrap_or(Value::Null))
    }

    fn undo(&self) -> Result<Value> {
        let mut g = self.lock();
        let prev = g
            .undo_stack
            .pop()
            .ok_or_else(|| NaveMixError::Backend("Nothing left to undo.".into()))?;
        g.state = prev;
        Ok(json!({ "undone": true }))
    }
}
