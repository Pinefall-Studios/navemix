//! Pluggable audio backend trait and concrete drivers (Simulated, Ableton Live, Behringer/Midas OSC, Yamaha RCP, Allen & Heath TCP MIDI, Soundcraft Ui, Offline .als).

pub mod ableton;
pub mod allen_heath;
pub mod als_writer;
pub mod discovery;
pub mod osc_mixer;
pub mod simulated;
pub mod soundcraft_ui;
pub mod yamaha_rcp;

use serde_json::Value;

use crate::error::Result;
use crate::models::{EqFilterType, LiveMetersFrame, MonitorMode, SessionSnapshot, TrackKind};

// These three drivers expose two destination strips. Validate before converting
// an index to a MIDI byte or composing a console address.
fn check_return(index: usize) -> Result<()> {
    if index >= 2 {
        return Err(crate::error::NaveMixError::Validation("Choose return A or B.".into()));
    }
    Ok(())
}

fn input_only(is_return: bool) -> Result<()> {
    if is_return {
        return Err(crate::error::NaveMixError::Validation("This control only works on inputs.".into()));
    }
    Ok(())
}

pub trait SessionBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn ping(&self) -> bool;
    fn snapshot(&self) -> SessionSnapshot;
    fn live_meters(&self) -> LiveMetersFrame;
    fn reset_meters(&self) -> Result<()>;
    fn get_meters(&self) -> Result<Value>;

    // Tracks
    fn create_track(&self, name: &str, kind: TrackKind) -> Result<Value>;
    fn create_return(&self, name: &str) -> Result<Value>;
    fn rename_track(&self, track_index: usize, new_name: &str, is_return: bool) -> Result<Value>;
    fn delete_track(&self, track_index: usize, is_return: bool) -> Result<Value>;
    fn set_track_color(&self, track_index: usize, color_name: &str, is_return: bool) -> Result<Value>;

    // Mixer & Live Mic
    fn set_volume(&self, track_index: usize, db: f64, is_return: bool) -> Result<Value>;
    fn set_pan(&self, track_index: usize, pan: f64, is_return: bool) -> Result<Value>;
    fn set_mute(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value>;
    fn set_solo(&self, track_index: usize, on: bool, is_return: bool) -> Result<Value>;
    fn set_send(&self, track_index: usize, return_index: usize, db: f64, is_return: bool) -> Result<Value>;
    fn set_record_arm(&self, track_index: usize, on: bool) -> Result<Value>;
    fn set_monitoring(&self, track_index: usize, mode: MonitorMode) -> Result<Value>;

    // Routing
    fn set_input(&self, track_index: usize, input_type: &str, channel: &str) -> Result<Value>;
    fn set_output(&self, track_index: usize, output_type: &str, channel: &str, is_return: bool) -> Result<Value>;

    // Devices, Safe Macros & EQ Eight
    fn list_presets(&self, device_name: &str) -> Result<Vec<String>>;
    fn load_device(
        &self,
        track_index: usize,
        device_name: &str,
        preset: Option<&str>,
        is_return: bool,
    ) -> Result<Value>;
    fn remove_device(&self, track_index: usize, device_name: &str, is_return: bool) -> Result<Value>;
    fn set_effect_macro(
        &self,
        track_index: usize,
        device_name: &str,
        macro_name: &str,
        value: Value,
        is_return: bool,
    ) -> Result<Value>;
    #[allow(clippy::too_many_arguments)]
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
    ) -> Result<Value>;
    fn reset_eq(&self, track_index: usize, is_return: bool) -> Result<Value>;

    // Transport, Songs (Scenes), Clips, Locators
    fn set_tempo(&self, bpm: f64) -> Result<Value>;
    fn play(&self) -> Result<Value>;
    fn stop(&self) -> Result<Value>;
    fn create_scene(&self, name: &str, bpm: Option<f64>, index: Option<usize>) -> Result<Value>;
    fn move_scene(&self, scene_index: usize, to_index: usize) -> Result<Value>;
    fn update_scene(
        &self,
        scene_index: usize,
        name: Option<&str>,
        bpm: Option<f64>,
        key: Option<&str>,
    ) -> Result<Value>;
    fn delete_scene(&self, scene_index: usize) -> Result<Value>;
    fn fire_scene(&self, scene_index: usize) -> Result<Value>;
    fn next_scene(&self) -> Result<Value>;
    fn transpose_scene(
        &self,
        scene_index: usize,
        semitones: i32,
        skip_tracks: Option<&[usize]>,
    ) -> Result<Value>;
    fn import_audio(
        &self,
        track_index: usize,
        scene_index: usize,
        file_path: &str,
        name: Option<&str>,
        gain_db: f64,
    ) -> Result<Value>;
    fn set_clip_gain(&self, track_index: usize, scene_index: usize, db: f64) -> Result<Value>;
    fn set_clip_active(&self, track_index: usize, scene_index: usize, on: bool) -> Result<Value>;
    fn delete_clip(&self, track_index: usize, scene_index: usize) -> Result<Value>;
    fn add_locator(&self, time_beats: f64, name: &str) -> Result<Value>;
    fn jump_to_locator(&self, locator_index: usize) -> Result<Value>;
    fn undo(&self) -> Result<Value>;
}
