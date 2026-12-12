//! Strongly-typed intent-only Action enum, validation, safety flags, fuzzy lookup, and Executor.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::audio::mixdown_stems;
use crate::backends::SessionBackend;
use crate::backends::als_writer::{RigSpec, TrackSpec};
use crate::eq::{EqBandUpdate, describe_eq, merge_eq};
use crate::error::{NaveMixError, Result};
use crate::models::{
    EqFilterType, FolderKey, MonitorMode, ReturnState, RiskLevel, SessionSnapshot, SongScene,
    TrackKind, TrackState, format_level, format_pan, round_n,
};
use crate::parts::{
    classify_folder, detect_stereo_pairs, folder_color, is_timecode_name, part_for,
    starting_fader_db,
};
use crate::storage::{FolderMemory, ImportMemory, SongMixMemory};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRequest {
    pub device: String,
    #[serde(default)]
    pub preset: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputRequest {
    pub destination: String, // "Master" | "Ext. Out" | "Sends Only"
    #[serde(default)]
    pub channel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqBandPatch {
    pub band: u8,
    #[serde(default = "default_true")]
    pub on: bool,
    #[serde(rename = "type", default)]
    pub filter_type: Option<EqFilterType>,
    #[serde(default)]
    pub freq_hz: Option<f64>,
    #[serde(default)]
    pub gain_db: Option<f64>,
    #[serde(default)]
    pub q: Option<f64>,
}

fn default_true() -> bool {
    true
}

fn default_listen_secs() -> f64 {
    4.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    AddTrack {
        name: String,
        #[serde(default)]
        kind: TrackKind,
        #[serde(default)]
        input: Option<String>,
        #[serde(default)]
        output: Option<OutputRequest>,
        #[serde(default)]
        monitoring: Option<MonitorMode>,
        #[serde(default)]
        volume_db: Option<f64>,
        #[serde(default)]
        pan: Option<f64>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        devices: Vec<DeviceRequest>,
    },
    AddReturn {
        name: String,
        #[serde(default)]
        devices: Vec<DeviceRequest>,
    },
    RenameTrack {
        track: String,
        new_name: String,
    },
    DeleteTrack {
        track: String,
    },
    SetVolume {
        track: String,
        #[serde(default)]
        db: Option<f64>,
        #[serde(default)]
        by_db: Option<f64>,
        #[serde(default)]
        song: Option<String>,
    },
    SetPan {
        track: String,
        pan: f64,
        #[serde(default)]
        song: Option<String>,
    },
    SetMute {
        track: String,
        on: bool,
        #[serde(default)]
        song: Option<String>,
    },
    SetSolo {
        track: String,
        on: bool,
    },
    SetMonitoring {
        track: String,
        mode: MonitorMode,
    },
    SetRecordArm {
        track: String,
        on: bool,
    },
    SetInput {
        track: String,
        #[serde(default)]
        input: Option<String>,
    },
    SetOutput {
        track: String,
        output: OutputRequest,
    },
    SetSend {
        track: String,
        to_return: String,
        #[serde(default)]
        db: Option<f64>,
        #[serde(default)]
        by_db: Option<f64>,
        #[serde(default)]
        song: Option<String>,
    },
    AddDevice {
        track: String,
        device: DeviceRequest,
    },
    RemoveDevice {
        track: String,
        device: String,
    },
    SetEffectMacro {
        track: String,
        device: String,
        #[serde(default)]
        dry_wet_pct: Option<f64>,
        #[serde(default)]
        decay_s: Option<f64>,
        #[serde(default)]
        delay_sync: Option<String>,
        #[serde(default)]
        feedback_pct: Option<f64>,
        #[serde(default)]
        intensity: Option<String>,
    },
    SetEq {
        track: String,
        #[serde(default)]
        bands: Vec<EqBandPatch>,
        #[serde(default)]
        flat_first: bool,
        #[serde(default)]
        song: Option<String>,
    },
    SetTempo {
        bpm: f64,
    },
    AddSong {
        name: String,
        #[serde(default)]
        bpm: Option<f64>,
        #[serde(default)]
        position: Option<usize>,
    },
    MoveSong {
        song: String,
        position: usize,
    },
    UpdateSong {
        song: String,
        #[serde(default)]
        new_name: Option<String>,
        #[serde(default)]
        bpm: Option<f64>,
        #[serde(default)]
        key: Option<String>,
    },
    TransposeSong {
        song: String,
        semitones: i32,
    },
    DeleteSong {
        song: String,
    },
    StartSong {
        song: String,
    },
    NextSong {},
    Transport {
        playing: bool,
    },
    SetColor {
        track: String,
        color: String,
    },
    MoveToFolder {
        track: String,
        folder: FolderKey,
    },
    ImportPart {
        part: String,
        files: Vec<String>,
        song: String,
        #[serde(default)]
        gain_db: Option<f64>,
    },
    SetClipGain {
        track: String,
        song: String,
        db: f64,
    },
    SaveCheckpoint {
        label: String,
        #[serde(default)]
        song: Option<String>,
    },
    RestoreCheckpoint {
        label: String,
        #[serde(default)]
        song: Option<String>,
    },
    Listen {
        #[serde(default)]
        song: Option<String>,
        #[serde(default = "default_listen_secs")]
        seconds: f64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposalPayload {
    pub actions: Vec<Action>,
}

impl Action {
    pub fn action_name(&self) -> &'static str {
        match self {
            Self::AddTrack { .. } => "add_track",
            Self::AddReturn { .. } => "add_return",
            Self::RenameTrack { .. } => "rename_track",
            Self::DeleteTrack { .. } => "delete_track",
            Self::SetVolume { .. } => "set_volume",
            Self::SetPan { .. } => "set_pan",
            Self::SetMute { .. } => "set_mute",
            Self::SetSolo { .. } => "set_solo",
            Self::SetMonitoring { .. } => "set_monitoring",
            Self::SetRecordArm { .. } => "set_record_arm",
            Self::SetInput { .. } => "set_input",
            Self::SetOutput { .. } => "set_output",
            Self::SetSend { .. } => "set_send",
            Self::AddDevice { .. } => "add_device",
            Self::RemoveDevice { .. } => "remove_device",
            Self::SetEffectMacro { .. } => "set_effect_macro",
            Self::SetEq { .. } => "set_eq",
            Self::SetTempo { .. } => "set_tempo",
            Self::AddSong { .. } => "add_song",
            Self::MoveSong { .. } => "move_song",
            Self::UpdateSong { .. } => "update_song",
            Self::TransposeSong { .. } => "transpose_song",
            Self::DeleteSong { .. } => "delete_song",
            Self::StartSong { .. } => "start_song",
            Self::NextSong {} => "next_song",
            Self::Transport { .. } => "transport",
            Self::SetColor { .. } => "set_color",
            Self::MoveToFolder { .. } => "move_to_folder",
            Self::ImportPart { .. } => "import_part",
            Self::SetClipGain { .. } => "set_clip_gain",
            Self::SaveCheckpoint { .. } => "save_checkpoint",
            Self::RestoreCheckpoint { .. } => "restore_checkpoint",
            Self::Listen { .. } => "listen",
        }
    }

    pub fn is_destructive(&self) -> bool {
        matches!(
            self,
            Self::DeleteTrack { .. } | Self::RemoveDevice { .. } | Self::DeleteSong { .. }
        )
    }

    pub fn is_audible(&self) -> bool {
        match self {
            Self::StartSong { .. } | Self::NextSong {} | Self::Listen { .. } => true,
            Self::Transport { playing } => *playing,
            _ => false,
        }
    }

    pub fn risk(&self) -> RiskLevel {
        if self.is_destructive() {
            RiskLevel::Destructive
        } else if self.is_audible() {
            RiskLevel::Audible
        } else {
            RiskLevel::Safe
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            Self::AddTrack { name, volume_db, pan, .. } => {
                if name.trim().is_empty() || name.len() > 64 {
                    return Err(NaveMixError::Validation("Track name must be 1–64 characters.".into()));
                }
                if let Some(v) = volume_db && !(-70.0..=6.0).contains(v) {
                    return Err(NaveMixError::Validation("volume_db must be between -70 and +6 dB.".into()));
                }
                if let Some(p) = pan && !(-1.0..=1.0).contains(p) {
                    return Err(NaveMixError::Validation("pan must be between -1 and 1.".into()));
                }
            }
            Self::SetVolume { db, by_db, .. } => {
                if db.is_some() == by_db.is_some() {
                    return Err(NaveMixError::Validation(
                        "set_volume requires either 'db' or 'by_db', not both.".into(),
                    ));
                }
                if let Some(v) = db && !(-70.0..=6.0).contains(v) {
                    return Err(NaveMixError::Validation("db must be between -70 and +6.".into()));
                }
                if let Some(d) = by_db && !(-36.0..=24.0).contains(d) {
                    return Err(NaveMixError::Validation("by_db must be between -36 and +24.".into()));
                }
            }
            Self::SetSend { db, by_db, .. } => {
                if db.is_some() == by_db.is_some() {
                    return Err(NaveMixError::Validation(
                        "set_send requires either 'db' or 'by_db', not both.".into(),
                    ));
                }
            }
            Self::SetPan { pan, .. } => {
                if !(-1.0..=1.0).contains(pan) {
                    return Err(NaveMixError::Validation("pan must be between -1 and 1.".into()));
                }
            }
            Self::SetOutput { output, .. } => {
                if !matches!(output.destination.as_str(), "Master" | "Ext. Out" | "Sends Only") {
                    return Err(NaveMixError::Validation(
                        "output.destination must be 'Master', 'Ext. Out', or 'Sends Only'.".into(),
                    ));
                }
            }
            Self::SetEq { bands, .. } => {
                if bands.len() > 8 {
                    return Err(NaveMixError::Validation("At most 8 EQ bands allowed.".into()));
                }
                for b in bands {
                    if !(1..=8).contains(&b.band) {
                        return Err(NaveMixError::Validation("EQ band must be 1–8.".into()));
                    }
                    if let Some(hz) = b.freq_hz && !(20.0..=20000.0).contains(&hz) {
                        return Err(NaveMixError::Validation("EQ freq_hz must be 20..20000.".into()));
                    }
                    if let Some(g) = b.gain_db && !(-12.0..=9.0).contains(&g) {
                        return Err(NaveMixError::Validation("Safe EQ gain_db range is -12..+9 dB.".into()));
                    }
                    if let Some(q) = b.q && !(0.3..=8.0).contains(&q) {
                        return Err(NaveMixError::Validation("EQ q must be 0.3..8.0.".into()));
                    }
                }
            }
            Self::SetTempo { bpm } => {
                if !(20.0..=300.0).contains(bpm) {
                    return Err(NaveMixError::Validation("BPM must be between 20 and 300.".into()));
                }
            }
            Self::TransposeSong { semitones, .. } => {
                if !(-12..=12).contains(semitones) {
                    return Err(NaveMixError::Validation("Transpose must be between -12 and +12.".into()));
                }
            }
            Self::ImportPart { files, .. } if files.is_empty() || files.len() > 40 => {
                return Err(NaveMixError::Validation("import_part requires 1–40 files.".into()));
            }
            _ => {}
        }
        Ok(())
    }

    pub fn describe(&self) -> String {
        match self {
            Self::AddTrack { name, kind, input, output, devices, .. } => {
                let k = match kind { TrackKind::Audio => "audio", TrackKind::Midi => "midi" };
                let mut bits = vec![format!("Add {k} track \"{name}\"")];
                if let Some(inp) = input {
                    bits.push(format!("from Input {inp}"));
                }
                if let Some(out) = output {
                    let dest = if out.destination == "Master" {
                        "Main speakers".to_string()
                    } else {
                        format!("{} {}", out.destination, out.channel).trim().to_string()
                    };
                    bits.push(format!("to {dest}"));
                }
                if !devices.is_empty() {
                    let ds: Vec<&str> = devices.iter().map(|d| d.device.as_str()).collect();
                    bits.push(format!("with {}", ds.join(", ")));
                }
                format!("{}.", bits.join(" "))
            }
            Self::AddReturn { name, devices } => {
                if devices.is_empty() {
                    format!("Add shared effect \"{name}\".")
                } else {
                    let ds: Vec<&str> = devices.iter().map(|d| d.device.as_str()).collect();
                    format!("Add shared effect \"{name}\" with {}.", ds.join(", "))
                }
            }
            Self::RenameTrack { track, new_name } => format!("Rename \"{track}\" to \"{new_name}\"."),
            Self::DeleteTrack { track } => format!("Remove track \"{track}\" from the set."),
            Self::SetVolume { track, db, by_db, song } => {
                let s = song.as_ref().map(|n| format!(" in \"{n}\"")).unwrap_or_default();
                if let Some(d) = by_db {
                    let dir = if *d >= 0.0 { "up" } else { "down" };
                    format!("Turn \"{track}\" {dir} {:.1} dB{s}.", d.abs())
                } else {
                    format!("Set \"{track}\" to {:+.1} dB{s}.", db.unwrap_or(0.0))
                }
            }
            Self::SetPan { track, pan, song } => {
                let s = song.as_ref().map(|n| format!(" in \"{n}\"")).unwrap_or_default();
                format!("Set \"{track}\" balance to {}{s}.", format_pan(*pan))
            }
            Self::SetMute { track, on, song } => {
                let v = if *on { "Mute" } else { "Unmute" };
                let s = song.as_ref().map(|n| format!(" in \"{n}\"")).unwrap_or_default();
                format!("{v} \"{track}\"{s}.")
            }
            Self::SetSolo { track, on } => format!("{} \"{track}\".", if *on { "Solo" } else { "Unsolo" }),
            Self::SetMonitoring { track, mode } => {
                let l = match mode { MonitorMode::In => "Live On", MonitorMode::Auto => "Auto", MonitorMode::Off => "Off" };
                format!("Set live mic monitoring on \"{track}\" to {l}.")
            }
            Self::SetRecordArm { track, on } => format!("{} \"{track}\" for live input.", if *on { "Arm" } else { "Disarm" }),
            Self::SetInput { track, input } => match input {
                Some(ch) if !ch.is_empty() => format!("Set \"{track}\" input to Input {ch}."),
                _ => format!("Turn off live input on \"{track}\" (No Input)."),
            },
            Self::SetOutput { track, output } => {
                let dest = if output.destination == "Master" {
                    "Main speakers".to_string()
                } else if output.destination == "Sends Only" {
                    "Shared effects only".to_string()
                } else {
                    format!("Output {}", output.channel).trim().to_string()
                };
                format!("Send \"{track}\" to {dest}.")
            }
            Self::SetSend { track, to_return, db, by_db, song } => {
                let s = song.as_ref().map(|n| format!(" in \"{n}\"")).unwrap_or_default();
                if let Some(d) = by_db {
                    let word = if *d >= 0.0 { "more" } else { "less" };
                    format!("Send {:.1} dB {word} of \"{track}\" to \"{to_return}\"{s}.", d.abs())
                } else {
                    format!("Set \"{track}\" send to \"{to_return}\" at {}{s}.", format_level(db.unwrap_or(-70.0)))
                }
            }
            Self::AddDevice { track, device } => {
                let p = device.preset.as_ref().map(|x| format!(" ({x})")).unwrap_or_default();
                format!("Add {}{p} to \"{track}\".", device.device)
            }
            Self::RemoveDevice { track, device } => format!("Remove {device} from \"{track}\"."),
            Self::SetEffectMacro { track, device, dry_wet_pct, decay_s, delay_sync, feedback_pct, intensity } => {
                let mut bits = Vec::new();
                if let Some(v) = dry_wet_pct { bits.push(format!("mix {}%", v.round() as i32)); }
                if let Some(v) = decay_s { bits.push(format!("decay {v:.1}s")); }
                if let Some(v) = delay_sync { bits.push(format!("sync {v}")); }
                if let Some(v) = feedback_pct { bits.push(format!("repeats {}%", v.round() as i32)); }
                if let Some(v) = intensity { bits.push(format!("{v} compression")); }
                let detail = if bits.is_empty() { "settings".into() } else { bits.join(", ") };
                format!("Adjust {device} on \"{track}\" ({detail}).")
            }
            Self::SetEq { track, bands, flat_first, song } => {
                let s = song.as_ref().map(|n| format!(" in \"{n}\"")).unwrap_or_default();
                if *flat_first && bands.is_empty() {
                    format!("Flatten the EQ on \"{track}\"{s}.")
                } else {
                    let prefix = if *flat_first { "Reset and shape" } else { "Adjust" };
                    let moves = bands.iter().map(|b| {
                        if !b.on {
                            return format!("band {} off", b.band);
                        }
                        let mut label = b.filter_type.map(|t| t.as_str().to_owned())
                            .unwrap_or_else(|| format!("band {}", b.band));
                        if let Some(hz) = b.freq_hz { label.push_str(&format!(" {hz:.0} Hz")); }
                        if let Some(db) = b.gain_db { label.push_str(&format!(" {db:+.1} dB")); }
                        if let Some(q) = b.q { label.push_str(&format!(" Q {q}")); }
                        label
                    }).collect::<Vec<_>>();
                    format!("{prefix} EQ on \"{track}\"{s} ({})", moves.join(", "))
                }
            }
            Self::SetTempo { bpm } => format!("Set tempo to {bpm:.1} BPM."),
            Self::AddSong { name, bpm, position } => {
                let b = bpm.map(|v| format!(" at {v:.0} BPM")).unwrap_or_default();
                let p = position.map(|v| format!(" at #{v}")).unwrap_or_default();
                format!("Add song \"{name}\"{b}{p}.")
            }
            Self::MoveSong { song, position } => format!("Move \"{song}\" to position #{position}."),
            Self::UpdateSong { song, new_name, bpm, key } => {
                let mut bits = Vec::new();
                if let Some(n) = new_name { bits.push(format!("rename to \"{n}\"")); }
                if let Some(b) = bpm { bits.push(format!("{b:.1} BPM")); }
                if let Some(k) = key { bits.push(format!("key of {k}")); }
                format!("Update \"{song}\" ({}).", if bits.is_empty() { "details".into() } else { bits.join(", ") })
            }
            Self::TransposeSong { song, semitones } => {
                if *semitones == 0 {
                    format!("Return \"{song}\" to its original key.")
                } else {
                    let w = if *semitones > 0 { "up" } else { "down" };
                    let n = semitones.abs();
                    format!("Transpose \"{song}\" {w} {n} half step{} (keeping tempo).", if n == 1 { "" } else { "s" })
                }
            }
            Self::DeleteSong { song } => format!("Remove song \"{song}\" from the setlist."),
            Self::StartSong { song } => format!("Start playing \"{song}\"."),
            Self::NextSong {} => "Advance and start the next song in the setlist.".into(),
            Self::Transport { playing } => if *playing { "Start playback.".into() } else { "Stop playback.".into() },
            Self::SetColor { track, color } => format!("Colour \"{track}\" {color}."),
            Self::MoveToFolder { track, folder } => format!("Move \"{track}\" to the {} group.", folder.as_str()),
            Self::ImportPart { part, files, song, .. } => {
                if files.len() == 1 {
                    format!("Import \"{part}\" for \"{song}\".")
                } else {
                    format!("Mix {} stems into \"{part}\" for \"{song}\".", files.len())
                }
            }
            Self::SetClipGain { track, song, db } => format!("Set \"{track}\" clip level in \"{song}\" to {db:+.1} dB."),
            Self::SaveCheckpoint { label, song } => {
                let s = song.as_ref().map(|n| format!(" for \"{n}\"")).unwrap_or_default();
                format!("Save mix snapshot \"{label}\"{s}.")
            }
            Self::RestoreCheckpoint { label, song } => {
                let s = song.as_ref().map(|n| format!(" for \"{n}\"")).unwrap_or_default();
                format!("Restore mix snapshot \"{label}\"{s}.")
            }
            Self::Listen { song, seconds } => {
                let t = song.as_ref().map(|n| format!(" to \"{n}\"")).unwrap_or_default();
                format!("Play and check output meters{t} for {seconds:.0}s.")
            }
        }
    }
}

pub fn parse_and_validate_actions(raw_actions: &[Value]) -> Result<Vec<Action>> {
    if raw_actions.is_empty() || raw_actions.len() > 150 {
        return Err(NaveMixError::Validation(
            "Proposal must contain between 1 and 150 actions.".into(),
        ));
    }
    let mut actions = Vec::with_capacity(raw_actions.len());
    for (i, val) in raw_actions.iter().enumerate() {
        let act: Action = serde_json::from_value(val.clone())
            .map_err(|e| NaveMixError::Validation(format!("Action #{}: {e}", i + 1)))?;
        act.validate()?;
        actions.push(act);
    }
    Ok(actions)
}

pub fn actions_to_rigspec(actions: &[Action], tempo: f64) -> (Option<RigSpec>, Vec<String>) {
    let mut tracks = Vec::new();
    let mut notes = Vec::new();
    for act in actions {
        match act {
            Action::AddTrack { name, kind, input, output, volume_db, pan, devices, .. } => {
                let mut inp_num: Option<u8> = None;
                if let Some(inp) = input {
                    if inp.contains('/') {
                        notes.push(format!(
                            "Stereo input \"{inp}\" on \"{name}\" requires Ableton open; exported as mono."
                        ));
                        inp_num = inp.split('/').next().and_then(|s| s.parse::<u8>().ok());
                    } else {
                        inp_num = inp.parse::<u8>().ok();
                    }
                }
                let out_ch = output
                    .as_ref()
                    .filter(|o| o.destination != "Master")
                    .map(|o| o.channel.clone());
                tracks.push(TrackSpec {
                    name: name.clone(),
                    kind: *kind,
                    input_channel: inp_num,
                    output_channel: out_ch,
                    volume_db: volume_db.unwrap_or(0.0),
                    pan: pan.unwrap_or(0.0),
                    devices: devices.iter().map(|d| d.device.clone()).collect(),
                });
            }
            _ => {
                notes.push(format!("\"{}\" only works with Ableton Live open.", act.describe()));
            }
        }
    }
    if tracks.is_empty() {
        (None, notes)
    } else {
        (Some(RigSpec { tempo, tracks }), notes)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StepOutcome {
    pub ok: bool,
    pub partial: bool,
    pub text: String,
    pub detail: Option<String>,
}

pub enum StripRef {
    Track(TrackState),
    Return(ReturnState),
}

impl StripRef {
    pub fn index(&self) -> usize {
        match self { Self::Track(t) => t.index, Self::Return(r) => r.index }
    }
    pub fn name(&self) -> &str {
        match self { Self::Track(t) => &t.name, Self::Return(r) => &r.name }
    }
    pub fn is_return(&self) -> bool {
        matches!(self, Self::Return(_))
    }
    pub fn volume_db(&self) -> f64 {
        match self { Self::Track(t) => t.volume_db, Self::Return(r) => r.volume_db }
    }
    pub fn eq(&self) -> Option<&crate::models::EqState> {
        match self { Self::Track(t) => t.eq.as_ref(), Self::Return(r) => r.eq.as_ref() }
    }
}

pub type RestoreCheckpointFn<'a> = &'a (dyn Fn(&str, &str) -> Result<()> + Send + Sync);

pub struct Executor<'a> {
    pub backend: Arc<dyn SessionBackend>,
    pub folders: Option<Arc<FolderMemory>>,
    pub mixes: Option<Arc<SongMixMemory>>,
    pub imports: Option<Arc<ImportMemory>>,
    pub parts_dir: PathBuf,
    pub on_touch: Option<&'a (dyn Fn(&str) + Send + Sync)>,
    pub on_pick_song: Option<&'a (dyn Fn(&str) + Send + Sync)>,
    pub on_restore_checkpoint: Option<RestoreCheckpointFn<'a>>,
    cached_snap: Option<SessionSnapshot>,
    pub new_track_fader_db: Option<f64>,
    pub last_detail: Option<String>,
}

impl<'a> Executor<'a> {
    pub fn new(
        backend: Arc<dyn SessionBackend>,
        folders: Option<Arc<FolderMemory>>,
        mixes: Option<Arc<SongMixMemory>>,
        imports: Option<Arc<ImportMemory>>,
        parts_dir: PathBuf,
    ) -> Self {
        Self {
            backend,
            folders,
            mixes,
            imports,
            parts_dir,
            on_touch: None,
            on_pick_song: None,
            on_restore_checkpoint: None,
            cached_snap: None,
            new_track_fader_db: None,
            last_detail: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.cached_snap = None;
    }

    pub fn snap(&mut self) -> SessionSnapshot {
        if self.cached_snap.is_none() {
            let mut s = self.backend.snapshot();
            if let Some(ref folders) = self.folders {
                for tr in &mut s.tracks {
                    tr.folder = folders.folder_for(&tr.name);
                    tr.keeps_key = folders.keeps_key(&tr.name);
                }
            }
            self.cached_snap = Some(s);
        }
        self.cached_snap.clone().expect("cached snap just populated")
    }

    fn touch(&self, name: &str) {
        if let Some(cb) = self.on_touch {
            cb(name);
        }
    }

    fn is_other_song(&self, song: Option<&str>) -> bool {
        let Some(song_name) = song else { return false };
        let Some(ref mixes) = self.mixes else { return false };
        mixes
            .current_song()
            .map(|cur| !cur.eq_ignore_ascii_case(song_name.trim()))
            .unwrap_or(false)
    }

    fn current_volume(&self, strip: &StripRef, song: Option<&str>) -> f64 {
        if self.is_other_song(song)
            && let Some(sname) = song
            && let Some(ref mixes) = self.mixes
            && let Some(saved) = mixes.get_song_mix(sname)
            && let Some(tv) = saved.tracks.get(&strip.name().to_ascii_lowercase())
        {
            return tv.volume_db;
        }
        strip.volume_db()
    }

    pub fn resolve_track(&mut self, query: &str, allow_return: bool) -> Result<StripRef> {
        let snap = self.snap();
        let q = query.trim();
        let ql = q.to_ascii_lowercase();

        if let Ok(num) = q.parse::<usize>()
            && num >= 1
            && num <= snap.tracks.len()
        {
            return Ok(StripRef::Track(snap.tracks[num - 1].clone()));
        }

        let mut exact = snap.tracks.iter().filter(|t| t.name.eq_ignore_ascii_case(q));
        if let Some(tr) = exact.next() {
            if exact.next().is_some() {
                return Err(NaveMixError::Validation(format!(
                    "More than one channel is named \"{q}\". Use the channel number."
                )));
            }
            return Ok(StripRef::Track(tr.clone()));
        }

        if allow_return {
            for ret in &snap.returns {
                let stripped = ret
                    .name
                    .strip_prefix(&format!("{}-", ret.letter))
                    .unwrap_or(&ret.name);
                if ret.name.eq_ignore_ascii_case(q)
                    || ret.letter.eq_ignore_ascii_case(q)
                    || stripped.eq_ignore_ascii_case(q)
                {
                    return Ok(StripRef::Return(ret.clone()));
                }
            }
        }

        // Word-subset fuzzy matching
        let words: Vec<String> = ql
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty() && !matches!(*w, "the" | "track" | "channel"))
            .map(str::to_string)
            .collect();
        let mut cands: Vec<StripRef> = Vec::new();
        if !words.is_empty() {
            for tr in &snap.tracks {
                let tl = tr.name.to_ascii_lowercase();
                if words.iter().all(|w| tl.contains(w)) {
                    cands.push(StripRef::Track(tr.clone()));
                }
            }
            if allow_return && cands.is_empty() {
                for ret in &snap.returns {
                    let rl = ret.name.to_ascii_lowercase();
                    if words.iter().all(|w| rl.contains(w)) {
                        cands.push(StripRef::Return(ret.clone()));
                    }
                }
            }
        }
        if cands.is_empty()
            && let Some(p) = part_for(q)
            && let Some(tr) = snap.tracks.iter().find(|t| t.name.eq_ignore_ascii_case(p))
        {
            cands.push(StripRef::Track(tr.clone()));
        }

        if cands.len() == 1 {
            return Ok(cands.remove(0));
        }
        if cands.len() > 1 {
            let names: Vec<&str> = cands.iter().map(StripRef::name).collect();
            return Err(NaveMixError::Validation(format!(
                "\"{query}\" matched multiple tracks ({}). Please be more specific.",
                names.join(", ")
            )));
        }
        let avail: Vec<&str> = snap.tracks.iter().map(|t| t.name.as_str()).collect();
        Err(NaveMixError::Validation(format!(
            "Couldn't find a track called \"{query}\". Available: {}.",
            if avail.is_empty() { "none".into() } else { avail.join(", ") }
        )))
    }

    pub fn resolve_return(&mut self, query: &str) -> Result<ReturnState> {
        match self.resolve_track(query, true)? {
            StripRef::Return(r) => Ok(r),
            StripRef::Track(_) => Err(NaveMixError::Validation(format!(
                "\"{query}\" is not a shared effect track."
            ))),
        }
    }

    pub fn resolve_song(&mut self, query: &str) -> Result<SongScene> {
        let snap = self.snap();
        let q = query.trim();
        let ql = q.to_ascii_lowercase();

        if let Ok(num) = q.parse::<usize>()
            && num >= 1
            && num <= snap.scenes.len()
        {
            return Ok(snap.scenes[num - 1].clone());
        }
        if let Some(sc) = snap.scenes.iter().find(|s| s.name.to_ascii_lowercase() == ql) {
            return Ok(sc.clone());
        }
        let words: Vec<String> = ql
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty() && !matches!(*w, "the" | "song"))
            .map(str::to_string)
            .collect();
        let matches: Vec<&SongScene> = snap
            .scenes
            .iter()
            .filter(|s| {
                let sl = s.name.to_ascii_lowercase();
                !words.is_empty() && words.iter().all(|w| sl.contains(w))
            })
            .collect();
        if matches.len() == 1 {
            return Ok(matches[0].clone());
        }
        let avail: Vec<&str> = snap.scenes.iter().map(|s| s.name.as_str()).collect();
        Err(NaveMixError::Validation(format!(
            "Couldn't find a song called \"{query}\". Songs in set: {}.",
            if avail.is_empty() { "none".into() } else { avail.join(", ") }
        )))
    }

    fn find_or_create_part_track(&mut self, part_name: &str) -> Result<TrackState> {
        let snap = self.snap();
        if let Some(tr) = snap.tracks.into_iter().find(|t| t.name.eq_ignore_ascii_case(part_name)) {
            return Ok(tr);
        }
        let created = self.backend.create_track(part_name, TrackKind::Audio)?;
        let idx = created["index"].as_u64().unwrap_or(0) as usize;
        let _ = self.backend.set_input(idx, "No Input", "");
        let folder = classify_folder(part_name);
        let _ = self.backend.set_track_color(idx, folder_color(folder), false);
        if let Some(vol) = self.new_track_fader_db {
            let _ = self.backend.set_volume(idx, vol, false);
        }
        if is_timecode_name(part_name) {
            let _ = self.backend.set_mute(idx, true, false);
        }
        self.invalidate();
        let s2 = self.snap();
        s2.tracks
            .into_iter()
            .find(|t| t.index == idx)
            .ok_or_else(|| NaveMixError::Backend(format!("Created track \"{part_name}\" not found.")))
    }

    pub fn execute_one(&mut self, action: &Action) -> Result<String> {
        self.last_detail = None;
        match action {
            Action::AddTrack { name, kind, input, output, monitoring, volume_db, pan, color, devices } => {
                let created = self.backend.create_track(name, *kind)?;
                let idx = created["index"].as_u64().unwrap_or(0) as usize;
                self.invalidate();
                self.touch(name);
                let mut notes = Vec::new();
                if let Some(inp) = input {
                    if let Err(e) = self.backend.set_input(idx, "Ext. In", inp) {
                        notes.push(e.to_string());
                    }
                    let mon = monitoring.unwrap_or(MonitorMode::In);
                    if let Err(e) = self.backend.set_monitoring(idx, mon) {
                        notes.push(e.to_string());
                    }
                } else if let Some(mon) = monitoring
                    && let Err(e) = self.backend.set_monitoring(idx, *mon)
                {
                    notes.push(e.to_string());
                }
                if let Some(out) = output
                    && let Err(e) = self.backend.set_output(idx, &out.destination, &out.channel, false)
                {
                    notes.push(e.to_string());
                }
                if let Some(v) = volume_db.or(self.new_track_fader_db)
                    && let Err(e) = self.backend.set_volume(idx, v, false)
                {
                    notes.push(e.to_string());
                }
                if let Some(p) = pan
                    && let Err(e) = self.backend.set_pan(idx, *p, false)
                {
                    notes.push(e.to_string());
                }
                if let Some(c) = color
                    && let Err(e) = self.backend.set_track_color(idx, c, false)
                {
                    notes.push(e.to_string());
                }
                if is_timecode_name(name) {
                    let _ = self.backend.set_mute(idx, true, false);
                }
                for dev in devices {
                    if let Err(e) = self.backend.load_device(idx, &dev.device, dev.preset.as_deref(), false) {
                        notes.push(e.to_string());
                    }
                }
                self.invalidate();
                if notes.is_empty() {
                    Ok(format!("Added \"{name}\"."))
                } else {
                    Ok(format!("Added \"{name}\". But {}.", notes.join("; ")))
                }
            }
            Action::AddReturn { name, devices } => {
                let res = self.backend.create_return(name)?;
                let idx = res["index"].as_u64().unwrap_or(0) as usize;
                let rname = res["name"].as_str().unwrap_or(name).to_string();
                let mut notes = Vec::new();
                for dev in devices {
                    if let Err(e) = self.backend.load_device(idx, &dev.device, dev.preset.as_deref(), true) {
                        notes.push(e.to_string());
                    }
                }
                self.invalidate();
                if notes.is_empty() {
                    Ok(format!("Added shared effect \"{rname}\"."))
                } else {
                    Ok(format!("Added shared effect \"{rname}\". But {}.", notes.join("; ")))
                }
            }
            Action::RenameTrack { track, new_name } => {
                let s = self.resolve_track(track, true)?;
                let old = s.name().to_string();
                self.backend.rename_track(s.index(), new_name, s.is_return())?;
                if !s.is_return() && let Some(ref f) = self.folders {
                    f.rename(&old, new_name);
                }
                self.invalidate();
                self.touch(new_name);
                Ok(format!("Renamed \"{old}\" to \"{new_name}\"."))
            }
            Action::DeleteTrack { track } => {
                let s = self.resolve_track(track, true)?;
                let name = s.name().to_string();
                self.backend.delete_track(s.index(), s.is_return())?;
                self.invalidate();
                Ok(format!("Removed \"{name}\" (Undo brings it back)."))
            }
            Action::SetVolume { track, db, by_db, song } => {
                let s = self.resolve_track(track, true)?;
                let target_db = if let Some(delta) = by_db {
                    (self.current_volume(&s, song.as_deref()) + delta).clamp(-70.0, 6.0)
                } else {
                    db.unwrap_or(0.0).clamp(-70.0, 6.0)
                };
                if self.is_other_song(song.as_deref()) && !s.is_return() {
                    let sname = song.as_deref().unwrap_or_default();
                    let snap = self.snap();
                    if let Some(ref mixes) = self.mixes {
                        mixes.update_track_in_song(sname, s.name(), Some(round_n(target_db, 2)), None, None, None, None, Some(&snap));
                    }
                    return Ok(format!("Saved \"{}\" at {} for \"{sname}\".", s.name(), format_level(target_db)));
                }
                let res = self.backend.set_volume(s.index(), target_db, s.is_return())?;
                let actual = res["volume_db"].as_f64().unwrap_or(target_db);
                self.invalidate();
                self.touch(s.name());
                if !s.is_return()
                    && let Some(mixes) = self.mixes.clone()
                    && let Some(cur) = mixes.current_song()
                {
                    let snap = self.snap();
                    mixes.update_track_in_song(&cur, s.name(), Some(actual), None, None, None, None, Some(&snap));
                }
                Ok(format!("Set \"{}\" to {}.", s.name(), format_level(actual)))
            }
            Action::SetPan { track, pan, song } => {
                let s = self.resolve_track(track, true)?;
                if self.is_other_song(song.as_deref()) && !s.is_return() {
                    let sname = song.as_deref().unwrap_or_default();
                    let snap = self.snap();
                    if let Some(ref mixes) = self.mixes {
                        mixes.update_track_in_song(sname, s.name(), None, Some(*pan), None, None, None, Some(&snap));
                    }
                    return Ok(format!("Saved \"{}\" balance at {} for \"{sname}\".", s.name(), format_pan(*pan)));
                }
                self.backend.set_pan(s.index(), *pan, s.is_return())?;
                self.invalidate();
                self.touch(s.name());
                if !s.is_return()
                    && let Some(mixes) = self.mixes.clone()
                    && let Some(cur) = mixes.current_song()
                {
                    let snap = self.snap();
                    mixes.update_track_in_song(&cur, s.name(), None, Some(*pan), None, None, None, Some(&snap));
                }
                Ok(format!("Set \"{}\" balance to {}.", s.name(), format_pan(*pan)))
            }
            Action::SetMute { track, on, song } => {
                let s = self.resolve_track(track, true)?;
                if self.is_other_song(song.as_deref()) && !s.is_return() {
                    let sname = song.as_deref().unwrap_or_default();
                    let snap = self.snap();
                    if let Some(ref mixes) = self.mixes {
                        mixes.update_track_in_song(sname, s.name(), None, None, Some(*on), None, None, Some(&snap));
                    }
                    return Ok(format!(
                        "Marked \"{}\" as {} in \"{sname}\".",
                        s.name(),
                        if *on { "left out" } else { "playing" }
                    ));
                }
                self.backend.set_mute(s.index(), *on, s.is_return())?;
                self.invalidate();
                self.touch(s.name());
                if !s.is_return()
                    && let Some(mixes) = self.mixes.clone()
                    && let Some(cur) = mixes.current_song()
                {
                    let snap = self.snap();
                    mixes.update_track_in_song(&cur, s.name(), None, None, Some(*on), None, None, Some(&snap));
                }
                Ok(format!("{} \"{}\".", if *on { "Muted" } else { "Unmuted" }, s.name()))
            }
            Action::SetSolo { track, on } => {
                let s = self.resolve_track(track, true)?;
                self.backend.set_solo(s.index(), *on, s.is_return())?;
                self.invalidate();
                self.touch(s.name());
                Ok(format!("{} \"{}\".", if *on { "Soloed" } else { "Unsoloed" }, s.name()))
            }
            Action::SetMonitoring { track, mode } => {
                let s = self.resolve_track(track, false)?;
                self.backend.set_monitoring(s.index(), *mode)?;
                self.invalidate();
                self.touch(s.name());
                Ok(format!("Set monitoring on \"{}\" to {}.", s.name(), mode.as_str()))
            }
            Action::SetRecordArm { track, on } => {
                let s = self.resolve_track(track, false)?;
                self.backend.set_record_arm(s.index(), *on)?;
                self.invalidate();
                self.touch(s.name());
                Ok(format!("{} \"{}\".", if *on { "Armed" } else { "Disarmed" }, s.name()))
            }
            Action::SetInput { track, input } => {
                let s = self.resolve_track(track, false)?;
                match input {
                    Some(ch) if !ch.is_empty() => {
                        self.backend.set_input(s.index(), "Ext. In", ch)?;
                        self.invalidate();
                        self.touch(s.name());
                        Ok(format!("Routed Input {ch} into \"{}\".", s.name()))
                    }
                    _ => {
                        self.backend.set_input(s.index(), "No Input", "")?;
                        self.invalidate();
                        self.touch(s.name());
                        Ok(format!("Set \"{}\" to No Input.", s.name()))
                    }
                }
            }
            Action::SetOutput { track, output } => {
                let s = self.resolve_track(track, true)?;
                self.backend.set_output(s.index(), &output.destination, &output.channel, s.is_return())?;
                self.invalidate();
                self.touch(s.name());
                let dest = if output.destination == "Master" {
                    "Main speakers".to_string()
                } else {
                    format!("{} {}", output.destination, output.channel).trim().to_string()
                };
                Ok(format!("Routed \"{}\" to {dest}.", s.name()))
            }
            Action::SetSend { track, to_return, db, by_db, song } => {
                let s = self.resolve_track(track, false)?;
                let ret = self.resolve_return(to_return)?;
                let cur_send = match &s {
                    StripRef::Track(t) => t
                        .sends
                        .iter()
                        .find(|x| x.return_index == ret.index)
                        .map(|x| x.level_db)
                        .unwrap_or(-70.0),
                    StripRef::Return(_) => -70.0,
                };
                let target_db = if let Some(d) = by_db {
                    (cur_send + d).clamp(-70.0, 6.0)
                } else {
                    db.unwrap_or(-70.0).clamp(-70.0, 6.0)
                };
                if self.is_other_song(song.as_deref()) {
                    let sname = song.as_deref().unwrap_or_default();
                    let snap = self.snap();
                    if let Some(ref mixes) = self.mixes {
                        mixes.update_track_in_song(sname, s.name(), None, None, None, Some((ret.name.clone(), round_n(target_db, 2))), None, Some(&snap));
                    }
                    return Ok(format!("Saved \"{}\" send to \"{}\" at {} for \"{sname}\".", s.name(), ret.name, format_level(target_db)));
                }
                self.backend.set_send(s.index(), ret.index, target_db, false)?;
                self.invalidate();
                self.touch(s.name());
                if let Some(mixes) = self.mixes.clone()
                    && let Some(cur) = mixes.current_song()
                {
                    let snap = self.snap();
                    mixes.update_track_in_song(&cur, s.name(), None, None, None, Some((ret.name.clone(), round_n(target_db, 2))), None, Some(&snap));
                }
                Ok(format!("Set \"{}\" send to \"{}\" at {}.", s.name(), ret.name, format_level(target_db)))
            }
            Action::AddDevice { track, device } => {
                let s = self.resolve_track(track, true)?;
                let res = self.backend.load_device(s.index(), &device.device, device.preset.as_deref(), s.is_return())?;
                self.invalidate();
                self.touch(s.name());
                let note = res["note"].as_str().unwrap_or("");
                let dev_name = res["device"].as_str().unwrap_or(&device.device);
                if note.is_empty() {
                    Ok(format!("Added {dev_name} to \"{}\".", s.name()))
                } else {
                    Ok(format!("Added {dev_name} to \"{}\". But {note}.", s.name()))
                }
            }
            Action::RemoveDevice { track, device } => {
                let s = self.resolve_track(track, true)?;
                let res = self.backend.remove_device(s.index(), device, s.is_return())?;
                self.invalidate();
                self.touch(s.name());
                Ok(format!("Removed {} from \"{}\".", res["removed"].as_str().unwrap_or(device), s.name()))
            }
            Action::SetEffectMacro { track, device, dry_wet_pct, decay_s, delay_sync, feedback_pct, intensity } => {
                let s = self.resolve_track(track, true)?;
                let mut changes: Vec<(&str, Value)> = Vec::new();
                if let Some(v) = dry_wet_pct { changes.push(("dry_wet_pct", json!(v))); }
                if let Some(v) = decay_s { changes.push(("decay_s", json!(v))); }
                if let Some(v) = delay_sync { changes.push(("delay_sync", json!(v))); }
                if let Some(v) = feedback_pct { changes.push(("feedback_pct", json!(v))); }
                if let Some(v) = intensity { changes.push(("intensity", json!(v))); }
                if changes.is_empty() {
                    return Err(NaveMixError::Validation("No effect adjustments were specified.".into()));
                }
                for (k, v) in changes {
                    self.backend.set_effect_macro(s.index(), device, k, v, s.is_return())?;
                }
                self.invalidate();
                self.touch(s.name());
                Ok(format!("Updated {device} on \"{}\".", s.name()))
            }
            Action::SetEq { track, bands, flat_first, song } => {
                let s = self.resolve_track(track, true)?;
                // Validate every requested band before a reset or any live write.
                if matches!(self.backend.name(), "yamaha_rcp" | "ah_sq" | "ah_qu" | "ah_avantis") {
                    return Err(NaveMixError::Validation("Adjust EQ directly on this console.".into()));
                }
                if self.backend.name() == "soundcraft_ui"
                    && bands.iter().any(|b| !matches!(b.filter_type, None | Some(EqFilterType::Bell)))
                {
                    return Err(NaveMixError::Validation("Ui EQ supports bell bands 1–4.".into()));
                }
                if let Some(eq) = s.eq()
                    && let Some(unknown) = bands.iter().find(|b| !eq.bands.iter().any(|slot| slot.band == b.band))
                {
                    return Err(NaveMixError::Validation(format!(
                        "EQ band {} is unavailable on {}. Choose one of its {} bands.",
                        unknown.band, s.name(), eq.bands.len()
                    )));
                }
                let updates: Vec<EqBandUpdate> = bands
                    .iter()
                    .map(|b| EqBandUpdate {
                        band: b.band,
                        on: Some(b.on),
                        filter_type: b.filter_type,
                        freq_hz: b.freq_hz,
                        gain_db: b.gain_db,
                        q: b.q,
                    })
                    .collect();

                if self.is_other_song(song.as_deref()) && !s.is_return() {
                    let sname = song.as_deref().unwrap_or_default();
                    let snap = self.snap();
                    if let Some(ref mixes) = self.mixes {
                        let base_eq = mixes
                            .get_song_mix(sname)
                            .and_then(|m| m.tracks.get(&s.name().to_ascii_lowercase()).and_then(|t| t.eq.clone()));
                        let mut merged = merge_eq(base_eq.as_ref().or_else(|| s.eq()), &updates, *flat_first);
                        if let Some(eq) = s.eq() {
                            merged.bands.truncate(eq.bands.len());
                        }
                        let desc = describe_eq(Some(&merged));
                        mixes.update_track_in_song(sname, s.name(), None, None, None, None, Some(merged), Some(&snap));
                        return Ok(format!("Saved EQ on \"{}\" for \"{sname}\": {desc}.", s.name()));
                    }
                }

                if *flat_first {
                    self.backend.reset_eq(s.index(), s.is_return())?;
                }
                for u in &updates {
                    self.backend.set_eq_band(s.index(), u.band, u.on, u.filter_type, u.freq_hz, u.gain_db, u.q, s.is_return())?;
                }
                self.invalidate();
                self.touch(s.name());
                let refreshed = self.resolve_track(s.name(), s.is_return())?;
                if !s.is_return()
                    && let Some(mixes) = self.mixes.clone()
                    && let Some(cur) = mixes.current_song()
                    && let Some(eq) = refreshed.eq().cloned()
                {
                    let snap = self.snap();
                    mixes.update_track_in_song(&cur, s.name(), None, None, None, None, Some(eq), Some(&snap));
                }
                Ok(format!("EQ on \"{}\" is now: {}.", s.name(), describe_eq(refreshed.eq())))
            }
            Action::SetTempo { bpm } => {
                let res = self.backend.set_tempo(*bpm)?;
                self.invalidate();
                Ok(format!("Set tempo to {} BPM.", res["tempo"].as_f64().unwrap_or(*bpm)))
            }
            Action::AddSong { name, bpm, position } => {
                let idx = position.map(|p| p.saturating_sub(1));
                let res = self.backend.create_scene(name, *bpm, idx)?;
                self.invalidate();
                Ok(format!("Added song \"{}\".", res["name"].as_str().unwrap_or(name)))
            }
            Action::MoveSong { song, position } => {
                let sc = self.resolve_song(song)?;
                self.backend.move_scene(sc.index, position.saturating_sub(1))?;
                self.invalidate();
                Ok(format!("Moved \"{}\" to #{position}.", sc.name))
            }
            Action::UpdateSong { song, new_name, bpm, key } => {
                let sc = self.resolve_song(song)?;
                let res = self.backend.update_scene(sc.index, new_name.as_deref(), *bpm, key.as_deref())?;
                self.invalidate();
                Ok(format!("Updated song \"{}\".", res["name"].as_str().unwrap_or(&sc.name)))
            }
            Action::TransposeSong { song, semitones } => {
                let sc = self.resolve_song(song)?;
                let snap = self.snap();
                let skip = self.folders.as_ref().map(|f| f.skip_track_indices(&snap));
                let res = self.backend.transpose_scene(sc.index, *semitones, skip.as_deref())?;
                self.invalidate();
                Ok(format!(
                    "Transposed \"{}\" by {:+} semitones ({} pitched clips warped, {} utility tracks kept unchanged).",
                    sc.name,
                    semitones,
                    res["clips"].as_u64().unwrap_or(0),
                    res["kept"].as_u64().unwrap_or(0)
                ))
            }
            Action::DeleteSong { song } => {
                let sc = self.resolve_song(song)?;
                self.backend.delete_scene(sc.index)?;
                self.invalidate();
                Ok(format!("Removed song \"{}\".", sc.name))
            }
            Action::StartSong { song } => {
                let sc = self.resolve_song(song)?;
                if let Some(cb) = self.on_pick_song {
                    cb(&sc.name);
                }
                self.backend.fire_scene(sc.index)?;
                self.invalidate();
                Ok(format!("Started \"{}\".", sc.name))
            }
            Action::NextSong {} => {
                let res = self.backend.next_scene()?;
                let name = res["name"].as_str().unwrap_or("Next song").to_string();
                if let Some(cb) = self.on_pick_song {
                    cb(&name);
                }
                self.invalidate();
                Ok(format!("Started next song: \"{name}\"."))
            }
            Action::Transport { playing } => {
                if *playing {
                    self.backend.play()?;
                } else {
                    self.backend.stop()?;
                }
                self.invalidate();
                Ok(if *playing { "Playback started.".into() } else { "Playback stopped.".into() })
            }
            Action::SetColor { track, color } => {
                let s = self.resolve_track(track, true)?;
                self.backend.set_track_color(s.index(), color, s.is_return())?;
                self.invalidate();
                self.touch(s.name());
                Ok(format!("Coloured \"{}\" {color}.", s.name()))
            }
            Action::MoveToFolder { track, folder } => {
                let s = self.resolve_track(track, false)?;
                let folders = self.folders.as_ref().ok_or_else(|| {
                    NaveMixError::Validation("Folder memory isn't available.".into())
                })?;
                folders.move_track(s.name(), Some(*folder));
                let _ = self.backend.set_track_color(s.index(), folder_color(*folder), false);
                self.invalidate();
                self.touch(s.name());
                Ok(format!("Moved \"{}\" into {}.", s.name(), folder.as_str()))
            }
            Action::ImportPart { part, files, song, gain_db } => {
                let imports = self.imports.as_ref().ok_or_else(|| {
                    NaveMixError::Validation("Import memory isn't available.".into())
                })?;
                let mut resolved: Vec<(String, PathBuf)> = Vec::new();
                for fid in files {
                    let p = imports.resolve(fid).ok_or_else(|| {
                        NaveMixError::Validation(format!("Couldn't find imported file \"{fid}\"."))
                    })?;
                    if !p.exists() {
                        return Err(NaveMixError::Validation(format!(
                            "Imported file no longer exists on disk: \"{fid}\"."
                        )));
                    }
                    resolved.push((fid.clone(), p));
                }

                let sc = match self.resolve_song(song) {
                    Ok(s) => s,
                    Err(_) => {
                        self.backend.create_scene(song, None, None)?;
                        self.invalidate();
                        self.resolve_song(song)?
                    }
                };
                let tr = self.find_or_create_part_track(part)?;
                let mut clip_gain = gain_db.unwrap_or(0.0);

                let audio_path = if resolved.len() == 1 {
                    resolved[0].1.clone()
                } else {
                    let fids: Vec<String> = resolved.iter().map(|(f, _)| f.clone()).collect();
                    let sides = detect_stereo_pairs(&fids);
                    let sources: Vec<(PathBuf, f64, i8)> = resolved
                        .iter()
                        .map(|(fid, p)| (p.clone(), 0.0, *sides.get(fid).unwrap_or(&0)))
                        .collect();
                    let safe_song: String = sc
                        .name
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
                        .collect();
                    let safe_part: String = part
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
                        .collect();
                    let out_wav = self.parts_dir.join(safe_song).join(format!("{safe_part}.wav"));
                    let mix = mixdown_stems(&sources, &out_wav)?;
                    clip_gain = round_n(
                        (clip_gain + mix["clip_gain_compensation_db"].as_f64().unwrap_or(0.0)).clamp(-70.0, 24.0),
                        2,
                    );
                    out_wav
                };

                self.backend.import_audio(tr.index, sc.index, &audio_path.to_string_lossy(), Some(part), clip_gain)?;
                self.invalidate();
                self.touch(&tr.name);
                Ok(format!(
                    "Imported \"{part}\" into \"{}\" ({} stem{}).",
                    sc.name,
                    resolved.len(),
                    if resolved.len() == 1 { "" } else { "s" }
                ))
            }
            Action::SetClipGain { track, song, db } => {
                let s = self.resolve_track(track, false)?;
                let sc = self.resolve_song(song)?;
                self.backend.set_clip_gain(s.index(), sc.index, *db)?;
                self.invalidate();
                self.touch(s.name());
                Ok(format!("Set \"{}\" clip gain in \"{}\" to {db:+.1} dB.", s.name(), sc.name))
            }
            Action::SaveCheckpoint { label, song } => {
                let mixes = self.mixes.clone().ok_or_else(|| {
                    NaveMixError::Validation("Song mix memory isn't available.".into())
                })?;
                let snap = self.snap();
                let sname = song
                    .clone()
                    .or_else(|| mixes.current_song())
                    .or_else(|| snap.scenes.first().map(|s| s.name.clone()))
                    .unwrap_or_else(|| "Default".into());
                let cp = mixes.save_checkpoint(&sname, label, SongMixMemory::extract_from_snapshot(&snap));
                Ok(format!("Saved snapshot \"{}\" for \"{sname}\".", cp.label))
            }
            Action::RestoreCheckpoint { label, song } => {
                let mixes = self.mixes.clone().ok_or_else(|| {
                    NaveMixError::Validation("Song snapshots aren't available.".into())
                })?;
                let restore_cb = self.on_restore_checkpoint.ok_or_else(|| {
                    NaveMixError::Validation("Snapshot restore handler isn't configured.".into())
                })?;
                let snap = self.snap();
                let sname = song
                    .clone()
                    .or_else(|| mixes.current_song())
                    .or_else(|| snap.scenes.first().map(|s| s.name.clone()))
                    .unwrap_or_else(|| "Default".into());
                let cp = mixes.find_checkpoint(&sname, label).ok_or_else(|| {
                    NaveMixError::Validation(format!("No snapshot matching \"{label}\" for \"{sname}\"."))
                })?;
                restore_cb(&sname, &cp.id)?;
                self.invalidate();
                Ok(format!("Restored snapshot \"{}\" for \"{sname}\" (previous mix auto-saved).", cp.label))
            }
            Action::Listen { song, seconds } => {
                let snap = self.snap();
                let mut started = false;
                if let Some(sname) = song {
                    let sc = self.resolve_song(sname)?;
                    self.backend.fire_scene(sc.index)?;
                    started = true;
                } else if !snap.is_playing {
                    return Err(NaveMixError::Validation(
                        "Nothing is playing — name a song to listen to.".into(),
                    ));
                }
                self.backend.reset_meters()?;
                let wait = if self.backend.name() == "simulated" {
                    seconds.min(0.20)
                } else {
                    seconds.clamp(1.0, 20.0)
                };
                thread::sleep(Duration::from_secs_f64(wait));
                let meters = self.backend.get_meters()?;
                if started {
                    let _ = self.backend.stop();
                }
                self.invalidate();
                let mut lines = vec!["Meter readings (0..1 scale):".to_string()];
                let count = meters["tracks"].as_array().map(Vec::len).unwrap_or(0);
                if let Some(arr) = meters["tracks"].as_array() {
                    for row in arr {
                        let clip = if row["clipping"].as_bool().unwrap_or(false) { " CLIPPING" } else { "" };
                        lines.push(format!(
                            "  - {}: peak {:.2}, avg {:.2}{clip}",
                            row["name"].as_str().unwrap_or("?"),
                            row["peak"].as_f64().unwrap_or(0.0),
                            row["average"].as_f64().unwrap_or(0.0)
                        ));
                    }
                }
                self.last_detail = Some(lines.join("\n"));
                Ok(format!("Checked output meters across {count} channels."))
            }
        }
    }
}

pub fn run_actions<F>(actions: &[Action], ex: &mut Executor<'_>, mut on_step: F) -> Vec<StepOutcome>
where
    F: FnMut(usize, &str, Option<&str>),
{
    let mut song_imports: HashMap<String, usize> = HashMap::new();
    for act in actions {
        if let Action::ImportPart { song, .. } = act {
            *song_imports.entry(song.to_ascii_lowercase()).or_insert(0) += 1;
        }
    }
    if let Some(&max_parts) = song_imports.values().max() {
        ex.new_track_fader_db = Some(starting_fader_db(max_parts));
    }

    let mut results = Vec::with_capacity(actions.len());
    let mut aborted = false;

    for (idx, act) in actions.iter().enumerate() {
        if aborted {
            let msg = format!("{} Not run — lost connection to audio rig.", act.describe());
            on_step(idx, "failed", Some(&msg));
            results.push(StepOutcome { ok: false, partial: false, text: msg, detail: None });
            continue;
        }
        on_step(idx, "working", None);
        match ex.execute_one(act) {
            Ok(text) => {
                let partial = text.contains(" But ");
                on_step(idx, if partial { "check" } else { "done" }, Some(&text));
                results.push(StepOutcome {
                    ok: true,
                    partial,
                    text,
                    detail: ex.last_detail.take(),
                });
            }
            Err(NaveMixError::BackendUnavailable(e)) => {
                aborted = true;
                let msg = format!("{} Lost connection: {e}", act.describe());
                on_step(idx, "failed", Some(&msg));
                results.push(StepOutcome { ok: false, partial: false, text: msg, detail: None });
            }
            Err(e) => {
                let msg = format!("{} {e}", act.describe());
                on_step(idx, "failed", Some(&msg));
                results.push(StepOutcome { ok: false, partial: false, text: msg, detail: None });
            }
        }
    }
    results
}

pub fn default_parts_dir_fallback() -> PathBuf {
    Path::new(".").join("Parts")
}
