//! Offline Ableton Live 12 (.als) gzipped XML session renderer with compile-time pointee-pool invariants.

use std::collections::HashSet;
use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};

use crate::error::{NaveMixError, Result};
use crate::models::TrackKind;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackSpec {
    pub name: String,
    pub kind: TrackKind,
    pub input_channel: Option<u8>,
    pub output_channel: Option<String>,
    pub volume_db: f64,
    pub pan: f64,
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RigSpec {
    pub tempo: f64,
    pub tracks: Vec<TrackSpec>,
}

pub fn gain_from_db(db: f64) -> f64 {
    10_f64.powf(db / 20.0)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Render a validated RigSpec into gzip-compressed Ableton Live 12 .als bytes + export notes.
/// Verifies XML well-formedness and pointee-pool ID uniqueness before gzipping.
pub fn render_als(spec: &RigSpec) -> Result<(Vec<u8>, Vec<String>)> {
    if spec.tracks.is_empty() {
        return Err(NaveMixError::Validation(
            "RigSpec must include at least one track.".into(),
        ));
    }

    let mut notes = Vec::new();
    let mut next_pointee: u32 = 100;
    let mut next_track_id: u32 = 10;

    let mut alloc = || -> u32 {
        let id = next_pointee;
        next_pointee += 1;
        id
    };

    let mut tracks_xml = String::new();

    for (idx, ts) in spec.tracks.iter().enumerate() {
        let tid = next_track_id;
        next_track_id += 1;
        let name_esc = xml_escape(&ts.name);
        let vol = gain_from_db(ts.volume_db.clamp(-70.0, 6.0));
        let pan = ts.pan.clamp(-1.0, 1.0);
        let p_vol_auto = alloc();
        let p_vol_mod = alloc();
        let p_pan_auto = alloc();
        let p_pan_mod = alloc();
        let p_send_auto = alloc();

        if let Some(ref out_ch) = ts.output_channel
            && !out_ch.is_empty()
            && out_ch != "Master"
        {
            notes.push(format!(
                "\"{}\" external output \"{out_ch}\" must be confirmed once opened in Ableton.",
                ts.name
            ));
        }

        for dev in &ts.devices {
            notes.push(format!(
                "Effect \"{dev}\" on \"{}\" requires Ableton open to load stock presets.",
                ts.name
            ));
        }

        match ts.kind {
            TrackKind::Audio => {
                let (in_target, in_upper, in_lower) = match ts.input_channel {
                    Some(ch) if ch >= 1 => (
                        format!("AudioIn/External/M{}", ch - 1),
                        "Ext. In".to_string(),
                        ch.to_string(),
                    ),
                    _ => ("AudioIn/None".to_string(), "No Input".to_string(), String::new()),
                };
                tracks_xml.push_str(&format!(
                    "\t\t\t<AudioTrack Id=\"{tid}\">\n\
                     \t\t\t\t<LomId Value=\"0\" />\n\
                     \t\t\t\t<Name>\n\
                     \t\t\t\t\t<EffectiveName Value=\"{name_esc}\" />\n\
                     \t\t\t\t\t<UserName Value=\"{name_esc}\" />\n\
                     \t\t\t\t</Name>\n\
                     \t\t\t\t<Color Value=\"{}\" />\n\
                     \t\t\t\t<DeviceChain>\n\
                     \t\t\t\t\t<AudioInputRouting>\n\
                     \t\t\t\t\t\t<Target Value=\"{in_target}\" />\n\
                     \t\t\t\t\t\t<UpperDisplayString Value=\"{in_upper}\" />\n\
                     \t\t\t\t\t\t<LowerDisplayString Value=\"{in_lower}\" />\n\
                     \t\t\t\t\t</AudioInputRouting>\n\
                     \t\t\t\t\t<AudioOutputRouting>\n\
                     \t\t\t\t\t\t<Target Value=\"AudioOut/Main\" />\n\
                     \t\t\t\t\t\t<UpperDisplayString Value=\"Master\" />\n\
                     \t\t\t\t\t\t<LowerDisplayString Value=\"\" />\n\
                     \t\t\t\t\t</AudioOutputRouting>\n\
                     \t\t\t\t\t<Mixer>\n\
                     \t\t\t\t\t\t<LomId Value=\"0\" />\n\
                     \t\t\t\t\t\t<Volume>\n\
                     \t\t\t\t\t\t\t<LomId Value=\"0\" />\n\
                     \t\t\t\t\t\t\t<Manual Value=\"{vol:.10}\" />\n\
                     \t\t\t\t\t\t\t<AutomationTarget Id=\"{p_vol_auto}\"><LockEnvelope Value=\"0\" /></AutomationTarget>\n\
                     \t\t\t\t\t\t\t<ModulationTarget Id=\"{p_vol_mod}\"><LockEnvelope Value=\"0\" /></ModulationTarget>\n\
                     \t\t\t\t\t\t</Volume>\n\
                     \t\t\t\t\t\t<Pan>\n\
                     \t\t\t\t\t\t\t<LomId Value=\"0\" />\n\
                     \t\t\t\t\t\t\t<Manual Value=\"{pan:.6}\" />\n\
                     \t\t\t\t\t\t\t<AutomationTarget Id=\"{p_pan_auto}\"><LockEnvelope Value=\"0\" /></AutomationTarget>\n\
                     \t\t\t\t\t\t\t<ModulationTarget Id=\"{p_pan_mod}\"><LockEnvelope Value=\"0\" /></ModulationTarget>\n\
                     \t\t\t\t\t\t</Pan>\n\
                     \t\t\t\t\t\t<Sends>\n\
                     \t\t\t\t\t\t\t<TrackSendHolder Id=\"0\">\n\
                     \t\t\t\t\t\t\t\t<Send>\n\
                     \t\t\t\t\t\t\t\t\t<Manual Value=\"0.0003162277571\" />\n\
                     \t\t\t\t\t\t\t\t\t<AutomationTarget Id=\"{p_send_auto}\"><LockEnvelope Value=\"0\" /></AutomationTarget>\n\
                     \t\t\t\t\t\t\t\t</Send>\n\
                     \t\t\t\t\t\t\t</TrackSendHolder>\n\
                     \t\t\t\t\t\t</Sends>\n\
                     \t\t\t\t\t</Mixer>\n\
                     \t\t\t\t\t<DeviceChain><Devices /></DeviceChain>\n\
                     \t\t\t\t</DeviceChain>\n\
                     \t\t\t</AudioTrack>\n",
                    idx % 70
                ));
            }
            TrackKind::Midi => {
                tracks_xml.push_str(&format!(
                    "\t\t\t<MidiTrack Id=\"{tid}\">\n\
                     \t\t\t\t<LomId Value=\"0\" />\n\
                     \t\t\t\t<Name>\n\
                     \t\t\t\t\t<EffectiveName Value=\"{name_esc}\" />\n\
                     \t\t\t\t\t<UserName Value=\"{name_esc}\" />\n\
                     \t\t\t\t</Name>\n\
                     \t\t\t\t<Color Value=\"{}\" />\n\
                     \t\t\t\t<DeviceChain>\n\
                     \t\t\t\t\t<AudioOutputRouting>\n\
                     \t\t\t\t\t\t<Target Value=\"AudioOut/Main\" />\n\
                     \t\t\t\t\t\t<UpperDisplayString Value=\"Master\" />\n\
                     \t\t\t\t\t\t<LowerDisplayString Value=\"\" />\n\
                     \t\t\t\t\t</AudioOutputRouting>\n\
                     \t\t\t\t\t<Mixer>\n\
                     \t\t\t\t\t\t<LomId Value=\"0\" />\n\
                     \t\t\t\t\t\t<Volume>\n\
                     \t\t\t\t\t\t\t<Manual Value=\"{vol:.10}\" />\n\
                     \t\t\t\t\t\t\t<AutomationTarget Id=\"{p_vol_auto}\"><LockEnvelope Value=\"0\" /></AutomationTarget>\n\
                     \t\t\t\t\t\t\t<ModulationTarget Id=\"{p_vol_mod}\"><LockEnvelope Value=\"0\" /></ModulationTarget>\n\
                     \t\t\t\t\t\t</Volume>\n\
                     \t\t\t\t\t\t<Pan>\n\
                     \t\t\t\t\t\t\t<Manual Value=\"{pan:.6}\" />\n\
                     \t\t\t\t\t\t\t<AutomationTarget Id=\"{p_pan_auto}\"><LockEnvelope Value=\"0\" /></AutomationTarget>\n\
                     \t\t\t\t\t\t\t<ModulationTarget Id=\"{p_pan_mod}\"><LockEnvelope Value=\"0\" /></ModulationTarget>\n\
                     \t\t\t\t\t\t</Pan>\n\
                     \t\t\t\t\t\t<Sends>\n\
                     \t\t\t\t\t\t\t<TrackSendHolder Id=\"0\">\n\
                     \t\t\t\t\t\t\t\t<Send>\n\
                     \t\t\t\t\t\t\t\t\t<Manual Value=\"0.0003162277571\" />\n\
                     \t\t\t\t\t\t\t\t\t<AutomationTarget Id=\"{p_send_auto}\"><LockEnvelope Value=\"0\" /></AutomationTarget>\n\
                     \t\t\t\t\t\t\t\t</Send>\n\
                     \t\t\t\t\t\t\t</TrackSendHolder>\n\
                     \t\t\t\t\t\t</Sends>\n\
                     \t\t\t\t\t</Mixer>\n\
                     \t\t\t\t\t<DeviceChain><Devices /></DeviceChain>\n\
                     \t\t\t\t</DeviceChain>\n\
                     \t\t\t</MidiTrack>\n",
                    idx % 70
                ));
            }
        }
    }

    let ret_tid = next_track_id;
    let p_ret_vol = alloc();
    let p_tempo = alloc();
    let final_next_pointee = next_pointee + 1;

    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <Ableton MajorVersion=\"5\" MinorVersion=\"12.0_12049\" SchemaChangeCount=\"3\" Creator=\"Ableton Live 12.1\" Revision=\"\">\n\
         \t<LiveSet>\n\
         \t\t<NextPointeeId Value=\"{final_next_pointee}\" />\n\
         \t\t<OverwriteProtectionNumber Value=\"3073\" />\n\
         \t\t<LomId Value=\"0\" />\n\
         \t\t<Tracks>\n\
         {tracks_xml}\
         \t\t\t<ReturnTrack Id=\"{ret_tid}\">\n\
         \t\t\t\t<LomId Value=\"0\" />\n\
         \t\t\t\t<Name>\n\
         \t\t\t\t\t<EffectiveName Value=\"A-Reverb\" />\n\
         \t\t\t\t\t<UserName Value=\"A-Reverb\" />\n\
         \t\t\t\t</Name>\n\
         \t\t\t\t<DeviceChain>\n\
         \t\t\t\t\t<Mixer>\n\
         \t\t\t\t\t\t<Volume>\n\
         \t\t\t\t\t\t\t<Manual Value=\"0.7079457844\" />\n\
         \t\t\t\t\t\t\t<AutomationTarget Id=\"{p_ret_vol}\"><LockEnvelope Value=\"0\" /></AutomationTarget>\n\
         \t\t\t\t\t\t</Volume>\n\
         \t\t\t\t\t</Mixer>\n\
         \t\t\t\t\t<DeviceChain><Devices /></DeviceChain>\n\
         \t\t\t\t</DeviceChain>\n\
         \t\t\t</ReturnTrack>\n\
         \t\t</Tracks>\n\
         \t\t<MasterTrack>\n\
         \t\t\t<LomId Value=\"0\" />\n\
         \t\t\t<DeviceChain>\n\
         \t\t\t\t<Mixer>\n\
         \t\t\t\t\t<Tempo>\n\
         \t\t\t\t\t\t<Manual Value=\"{:.2}\" />\n\
         \t\t\t\t\t\t<AutomationTarget Id=\"{p_tempo}\"><LockEnvelope Value=\"0\" /></AutomationTarget>\n\
         \t\t\t\t\t</Tempo>\n\
         \t\t\t\t</Mixer>\n\
         \t\t\t</DeviceChain>\n\
         \t\t</MasterTrack>\n\
         \t\t<Scenes />\n\
         \t</LiveSet>\n\
         </Ableton>\n",
        spec.tempo.clamp(20.0, 300.0)
    );

    // Self-verify XML structure & pointee-pool invariants before compressing
    let doc = roxmltree::Document::parse(&xml)
        .map_err(|e| NaveMixError::Validation(format!("Generated invalid .als XML: {e}")))?;
    let mut seen = HashSet::new();
    let mut max_id = 0u32;
    for node in doc.descendants() {
        let tag = node.tag_name().name();
        if (tag == "Pointee" || tag.ends_with("Target"))
            && let Some(id_str) = node.attribute("Id")
            && let Ok(id) = id_str.parse::<u32>()
        {
            if !seen.insert(id) {
                return Err(NaveMixError::Validation(format!(
                    "Duplicate pointee ID {id} in generated .als."
                )));
            }
            max_id = max_id.max(id);
        }
    }
    if final_next_pointee <= max_id {
        return Err(NaveMixError::Validation("NextPointeeId invariant violated.".into()));
    }

    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(xml.as_bytes())?;
    let gz = enc.finish()?;
    Ok((gz, notes))
}
