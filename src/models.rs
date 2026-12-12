//! Canonical strongly-typed domain models for NaveMix sessions, tracks, songs, EQ, and proposals.

use std::collections::BTreeMap;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderKey {
    Vocals,
    Instruments,
    Playback,
    Other,
}

impl FolderKey {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Vocals => "vocals",
            Self::Instruments => "instruments",
            Self::Playback => "playback",
            Self::Other => "other",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "vocals" => Some(Self::Vocals),
            "instruments" => Some(Self::Instruments),
            "playback" => Some(Self::Playback),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitorMode {
    In,
    Auto,
    Off,
}

impl MonitorMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Auto => "auto",
            Self::Off => "off",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TrackKind {
    #[default]
    Audio,
    Midi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EqFilterType {
    #[serde(rename = "low cut 48")]
    LowCut48,
    #[serde(rename = "low cut")]
    LowCut,
    #[serde(rename = "low shelf")]
    LowShelf,
    #[serde(rename = "bell")]
    Bell,
    #[serde(rename = "notch")]
    Notch,
    #[serde(rename = "high shelf")]
    HighShelf,
    #[serde(rename = "high cut")]
    HighCut,
    #[serde(rename = "high cut 48")]
    HighCut48,
}

impl EqFilterType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LowCut48 => "low cut 48",
            Self::LowCut => "low cut",
            Self::LowShelf => "low shelf",
            Self::Bell => "bell",
            Self::Notch => "notch",
            Self::HighShelf => "high shelf",
            Self::HighCut => "high cut",
            Self::HighCut48 => "high cut 48",
        }
    }

    pub fn live_index(&self) -> usize {
        match self {
            Self::LowCut48 => 0,
            Self::LowCut => 1,
            Self::LowShelf => 2,
            Self::Bell => 3,
            Self::Notch => 4,
            Self::HighShelf => 5,
            Self::HighCut => 6,
            Self::HighCut48 => 7,
        }
    }

    pub fn from_live_name(name: &str) -> Self {
        let low = name.trim().to_ascii_lowercase();
        if low.contains("48") && (low.contains("high pass") || low.contains("low cut")) {
            Self::LowCut48
        } else if low.contains("high pass") || low.contains("low cut") {
            Self::LowCut
        } else if low.contains("low shelf") {
            Self::LowShelf
        } else if low.contains("notch") {
            Self::Notch
        } else if low.contains("high shelf") {
            Self::HighShelf
        } else if low.contains("48") && (low.contains("low pass") || low.contains("high cut")) {
            Self::HighCut48
        } else if low.contains("low pass") || low.contains("high cut") {
            Self::HighCut
        } else {
            Self::Bell
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    Safe,
    Audible,
    Destructive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProposalStatus {
    Pending,
    Applying,
    Incomplete,
    Applied,
    Dismissed,
    Exported,
    Superseded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Waiting,
    Working,
    Done,
    Check,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderMeta {
    pub key: FolderKey,
    pub label: String,
    pub color: String,
}

pub fn folder_meta() -> Vec<FolderMeta> {
    vec![
        FolderMeta {
            key: FolderKey::Vocals,
            label: "Vocals".into(),
            color: "coral".into(),
        },
        FolderMeta {
            key: FolderKey::Instruments,
            label: "Instruments".into(),
            color: "cobalt".into(),
        },
        FolderMeta {
            key: FolderKey::Playback,
            label: "Click & Playback".into(),
            color: "teal".into(),
        },
        FolderMeta {
            key: FolderKey::Other,
            label: "Other".into(),
            color: "slate".into(),
        },
    ]
}

pub const TRACK_COLORS: &[(&str, u32)] = &[
    ("coral", 0xD95B5B),
    ("crimson", 0xB83B3B),
    ("amber", 0xD99038),
    ("gold", 0xC9A834),
    ("sage", 0x5A9E6F),
    ("teal", 0x359696),
    ("sky", 0x4E8DC4),
    ("cobalt", 0x4669B8),
    ("indigo", 0x7359B8),
    ("plum", 0xA8558A),
    ("slate", 0x737B87),
    ("sand", 0xA89B86),
];

pub fn color_rgb(name: &str) -> Option<u32> {
    let low = name.trim().to_ascii_lowercase();
    TRACK_COLORS
        .iter()
        .find(|(k, _)| *k == low)
        .map(|(_, rgb)| *rgb)
}

pub fn color_hex_map() -> BTreeMap<String, String> {
    TRACK_COLORS
        .iter()
        .map(|(k, rgb)| ((*k).to_string(), format!("#{:06x}", rgb)))
        .collect()
}

pub fn nearest_color_name(rgb: u32) -> String {
    let r = ((rgb >> 16) & 0xFF) as i64;
    let g = ((rgb >> 8) & 0xFF) as i64;
    let b = (rgb & 0xFF) as i64;
    let mut best = "slate";
    let mut best_dist = i64::MAX;
    for &(name, val) in TRACK_COLORS {
        let cr = ((val >> 16) & 0xFF) as i64;
        let cg = ((val >> 8) & 0xFF) as i64;
        let cb = (val & 0xFF) as i64;
        let d = (r - cr).pow(2) + (g - cg).pow(2) + (b - cb).pow(2);
        if d < best_dist {
            best_dist = d;
            best = name;
        }
    }
    best.to_string()
}

/// Nonlinear console fader law matching Ableton Live's travel: -70 dB -> 0%, 0 dB -> 80%, +6 dB -> 100%.
const FADER_LAW: &[(f64, f64)] = &[
    (-70.0, 0.0),
    (-50.0, 8.0),
    (-40.0, 16.0),
    (-30.0, 28.0),
    (-20.0, 42.0),
    (-10.0, 60.0),
    (-5.0, 70.0),
    (0.0, 80.0),
    (6.0, 100.0),
];

pub fn db_to_percent(db: f64) -> i32 {
    if !db.is_finite() || db <= -70.0 {
        return 0;
    }
    if db >= 6.0 {
        return 100;
    }
    for win in FADER_LAW.windows(2) {
        let (d0, p0) = win[0];
        let (d1, p1) = win[1];
        if db >= d0 && db <= d1 {
            let frac = (db - d0) / (d1 - d0);
            return (p0 + frac * (p1 - p0)).round() as i32;
        }
    }
    80
}

pub fn percent_to_db(pct: f64) -> f64 {
    if !pct.is_finite() || pct <= 0.0 {
        return -70.0;
    }
    if pct >= 100.0 {
        return 6.0;
    }
    for win in FADER_LAW.windows(2) {
        let (d0, p0) = win[0];
        let (d1, p1) = win[1];
        if pct >= p0 && pct <= p1 {
            let frac = (pct - p0) / (p1 - p0);
            return ((d0 + frac * (d1 - d0)) * 100.0).round() / 100.0;
        }
    }
    0.0
}

pub fn format_level(db: f64) -> String {
    let pct = db_to_percent(db);
    if pct <= 0 {
        "Off".to_string()
    } else {
        format!("{pct}%")
    }
}

pub fn format_pan(pan: f64) -> String {
    if pan.abs() < 0.03 {
        "Centre".to_string()
    } else {
        let pct = (pan.abs() * 100.0).round() as i32;
        if pan < 0.0 {
            format!("{pct}% left")
        } else {
            format!("{pct}% right")
        }
    }
}

pub fn utc_now_iso() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn round_n(v: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    (v * factor).round() / factor
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqBand {
    pub band: u8,
    pub on: bool,
    #[serde(rename = "type")]
    pub filter_type: EqFilterType,
    pub freq_hz: f64,
    pub gain_db: f64,
    pub q: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqState {
    pub on: bool,
    pub bands: Vec<EqBand>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceState {
    pub name: String,
    pub preset: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub macros: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingSide {
    #[serde(rename = "type")]
    pub route_type: String,
    pub channel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendLevel {
    pub return_index: usize,
    pub return_name: String,
    pub level_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipInfo {
    pub scene_index: usize,
    pub name: String,
    pub file_path: Option<String>,
    pub length_sec: f64,
    pub gain_db: f64,
    pub active: bool,
    pub pitch_semitones: i32,
    pub warped: bool,
    pub is_playing: bool,
    pub loud_dbfs: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct MeterReading {
    pub peak: f64,
    pub average: f64,
    pub clipping: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackState {
    pub index: usize,
    pub name: String,
    pub kind: TrackKind,
    pub folder: FolderKey,
    pub color: String,
    pub color_rgb: u32,
    pub volume_db: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
    pub record_arm: bool,
    pub monitoring: MonitorMode,
    pub input: RoutingSide,
    pub output: RoutingSide,
    pub sends: Vec<SendLevel>,
    pub devices: Vec<DeviceState>,
    pub eq: Option<EqState>,
    pub clips: Vec<ClipInfo>,
    pub meter: MeterReading,
    pub keeps_key: bool,
    pub is_live_input: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReturnState {
    pub index: usize,
    pub letter: String,
    pub name: String,
    pub color: String,
    pub volume_db: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
    pub output: RoutingSide,
    pub devices: Vec<DeviceState>,
    pub eq: Option<EqState>,
    pub meter: MeterReading,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MasterState {
    pub volume_db: f64,
    pub meter: MeterReading,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SongScene {
    pub index: usize,
    pub name: String,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub transpose: Option<i32>,
    pub is_playing: bool,
    #[serde(default)]
    pub sections: Vec<(String, f64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Locator {
    pub index: usize,
    pub name: String,
    pub time_beats: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub backend: String,
    pub connected: bool,
    pub backend_error: Option<String>,
    pub tempo: f64,
    pub time_sig_num: u8,
    pub time_sig_den: u8,
    pub is_playing: bool,
    pub active_scene_index: Option<usize>,
    pub tracks: Vec<TrackState>,
    pub returns: Vec<ReturnState>,
    pub master: MasterState,
    pub scenes: Vec<SongScene>,
    pub locators: Vec<Locator>,
    pub available_inputs: Vec<String>,
    pub available_outputs: Vec<String>,
    pub stock_devices: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticItem {
    pub severity: String, // "critical" | "warning"
    pub track: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposalStepView {
    pub index: usize,
    pub action: String,
    pub text: String,
    pub risk: RiskLevel,
    pub destructive: bool,
    pub audible: bool,
    pub status: StepStatus,
    pub result_text: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposalRecord {
    pub id: String,
    pub created_at: String,
    pub status: ProposalStatus,
    pub agent: Option<String>,
    pub summary: String,
    pub actions: Vec<Value>,
    pub steps: Vec<ProposalStepView>,
    pub exportable: bool,
    pub export_notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatEntry {
    pub id: String,
    pub role: String, // "user" | "assistant" | "expert" | "note" | "heard"
    pub text: String,
    pub agent: Option<String>,
    pub thinking: Option<String>,
    pub proposal_id: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomFact {
    pub id: u32,
    pub text: String,
    pub added: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackMixValues {
    pub volume_db: f64,
    pub pan: f64,
    pub mute: bool,
    #[serde(default)]
    pub sends: BTreeMap<String, f64>,
    pub eq: Option<EqState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SongMixData {
    #[serde(default)]
    pub tracks: BTreeMap<String, TrackMixValues>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointRecord {
    pub id: String,
    pub label: String,
    pub created_at: String,
    pub mix: SongMixData,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudioInputSpectrum {
    pub sub: f64,      // 20-80 Hz normalized 0..1
    pub low: f64,      // 80-250 Hz normalized 0..1
    pub low_mid: f64,  // 250-800 Hz normalized 0..1
    pub high_mid: f64, // 800-4000 Hz normalized 0..1
    pub high: f64,     // 4000-16000 Hz normalized 0..1
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudioInputMeterReading {
    pub source_id: String,
    pub active: bool,
    pub peak: f64,
    pub average: f64,
    pub peak_dbfs: f64,
    pub rms_dbfs: f64,
    pub clipping: bool,
    #[serde(default)]
    pub spectrum: AudioInputSpectrum,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ringing_hz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveMetersFrame {
    pub fresh: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracks: Option<Vec<MeterReading>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub returns: Option<Vec<MeterReading>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master: Option<MeterReading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_inputs: Option<Vec<AudioInputMeterReading>>,
}
