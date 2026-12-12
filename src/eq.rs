//! 8-band EQ transfer-function math, curve merging, and holistic Sunday session diagnostics.

use std::sync::OnceLock;

use regex::Regex;

use crate::models::{
    DiagnosticItem, EqBand, EqFilterType, EqState, FolderKey, MonitorMode, SessionSnapshot, round_n,
};

#[derive(Debug, Clone)]
pub struct EqBandUpdate {
    pub band: u8,
    pub on: Option<bool>,
    pub filter_type: Option<EqFilterType>,
    pub freq_hz: Option<f64>,
    pub gain_db: Option<f64>,
    pub q: Option<f64>,
}

pub fn default_flat_eq() -> EqState {
    EqState {
        on: true,
        bands: vec![
            EqBand { band: 1, on: false, filter_type: EqFilterType::LowCut, freq_hz: 80.0, gain_db: 0.0, q: 0.71 },
            EqBand { band: 2, on: false, filter_type: EqFilterType::LowShelf, freq_hz: 120.0, gain_db: 0.0, q: 0.71 },
            EqBand { band: 3, on: false, filter_type: EqFilterType::Bell, freq_hz: 350.0, gain_db: 0.0, q: 1.0 },
            EqBand { band: 4, on: false, filter_type: EqFilterType::Bell, freq_hz: 1000.0, gain_db: 0.0, q: 1.0 },
            EqBand { band: 5, on: false, filter_type: EqFilterType::Bell, freq_hz: 3000.0, gain_db: 0.0, q: 1.0 },
            EqBand { band: 6, on: false, filter_type: EqFilterType::Bell, freq_hz: 5000.0, gain_db: 0.0, q: 1.0 },
            EqBand { band: 7, on: false, filter_type: EqFilterType::HighShelf, freq_hz: 8000.0, gain_db: 0.0, q: 0.71 },
            EqBand { band: 8, on: false, filter_type: EqFilterType::HighCut, freq_hz: 16000.0, gain_db: 0.0, q: 0.71 },
        ],
    }
}

pub fn merge_eq(base: Option<&EqState>, updates: &[EqBandUpdate], flat_first: bool) -> EqState {
    let mut current = if flat_first {
        default_flat_eq()
    } else {
        base.cloned().unwrap_or_else(default_flat_eq)
    };

    // Ensure all 8 bands exist in order
    if current.bands.len() < 8 {
        let flat = default_flat_eq();
        for fb in flat.bands {
            if !current.bands.iter().any(|b| b.band == fb.band) {
                current.bands.push(fb);
            }
        }
        current.bands.sort_by_key(|b| b.band);
    }

    for upd in updates {
        if let Some(band) = current.bands.iter_mut().find(|b| b.band == upd.band) {
            if let Some(on) = upd.on {
                band.on = on;
            }
            if let Some(ft) = upd.filter_type {
                band.filter_type = ft;
            }
            if let Some(hz) = upd.freq_hz {
                band.freq_hz = hz.clamp(20.0, 20000.0);
            }
            if let Some(db) = upd.gain_db {
                band.gain_db = round_n(db.clamp(-15.0, 15.0), 2);
            }
            if let Some(q) = upd.q {
                band.q = round_n(q.clamp(0.2, 12.0), 2);
            }
        }
    }
    current.on = true;
    current
}

pub fn format_hz(hz: f64) -> String {
    if hz >= 1000.0 {
        let khz = hz / 1000.0;
        if khz < 10.0 {
            format!("{khz:.1} kHz")
        } else {
            format!("{khz:.0} kHz")
        }
    } else {
        format!("{} Hz", hz.round() as i64)
    }
}

fn band_is_active(band: &EqBand) -> bool {
    if !band.on {
        return false;
    }
    match band.filter_type {
        EqFilterType::LowCut
        | EqFilterType::LowCut48
        | EqFilterType::HighCut
        | EqFilterType::HighCut48
        | EqFilterType::Notch => true,
        _ => band.gain_db.abs() >= 0.3,
    }
}

pub fn describe_eq(eq: Option<&EqState>) -> String {
    let Some(eq) = eq else {
        return "none".to_string();
    };
    if !eq.on {
        return "switched off".to_string();
    }
    let active: Vec<&EqBand> = eq.bands.iter().filter(|b| band_is_active(b)).collect();
    if active.is_empty() {
        return "flat".to_string();
    }
    active
        .iter()
        .map(|b| {
            let freq = format_hz(b.freq_hz);
            match b.filter_type {
                EqFilterType::LowCut
                | EqFilterType::LowCut48
                | EqFilterType::HighCut
                | EqFilterType::HighCut48 => {
                    format!("B{} {} @ {}", b.band, b.filter_type.as_str(), freq)
                }
                EqFilterType::Notch => {
                    format!("B{} notch @ {} (Q {:.1})", b.band, freq, b.q)
                }
                _ => {
                    let sign = if b.gain_db >= 0.0 { "+" } else { "" };
                    format!(
                        "B{} {} {}{:.1} dB @ {} (Q {:.1})",
                        b.band,
                        b.filter_type.as_str(),
                        sign,
                        b.gain_db,
                        freq,
                        b.q
                    )
                }
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn low_end_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(bass|kick|drum|sub|808|low|perc)\b").expect("valid regex"))
}

fn vocal_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(vox|vocal|lead|bgv|choir|singer|mic|pastor|speech)\b").expect("valid regex")
    })
}

fn playback_utility_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(click|guide|cue|count|smpte|timecode|ltc|metronome)\b").expect("valid regex")
    })
}

fn smpte_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(smpte|timecode|ltc)\b").expect("valid regex"))
}

pub fn diagnose_eq(eq: Option<&EqState>, track_name: &str) -> Vec<String> {
    let Some(eq) = eq else {
        return Vec::new();
    };
    if !eq.on {
        return Vec::new();
    }
    let mut issues = Vec::new();
    let is_low_end = low_end_re().is_match(track_name);
    let is_vocal = vocal_re().is_match(track_name);
    let mut has_low_cut = false;

    for b in &eq.bands {
        if !b.on {
            continue;
        }
        let freq = format_hz(b.freq_hz);
        match b.filter_type {
            EqFilterType::LowCut | EqFilterType::LowCut48 => {
                has_low_cut = true;
                let limit = if is_low_end { 75.0 } else { 180.0 };
                if b.freq_hz > limit {
                    issues.push(format!(
                        "Band {} low cut at {} is cutting too high for {}",
                        b.band, freq, track_name
                    ));
                }
            }
            EqFilterType::HighCut | EqFilterType::HighCut48 => {
                if b.freq_hz < 4500.0 && !is_low_end {
                    issues.push(format!(
                        "Band {} high cut at {} makes {} overly dull",
                        b.band, freq, track_name
                    ));
                }
            }
            EqFilterType::Notch => {
                issues.push(format!("Band {} uses an aggressive notch at {}", b.band, freq));
            }
            _ => {
                if b.gain_db > 6.0 {
                    issues.push(format!(
                        "Band {} boosts +{:.1} dB at {} (harsh/extreme)",
                        b.band, b.gain_db, freq
                    ));
                }
                if b.gain_db < -12.0 {
                    issues.push(format!(
                        "Band {} cuts {:.1} dB at {} (hollow/extreme)",
                        b.band, b.gain_db, freq
                    ));
                }
                if b.filter_type == EqFilterType::Bell && b.gain_db > 3.5 && b.q >= 4.0 {
                    issues.push(format!(
                        "Band {} has a narrow ringing boost (+{:.1} dB, Q {:.1}) at {}",
                        b.band, b.gain_db, b.q, freq
                    ));
                }
                if b.filter_type == EqFilterType::LowShelf && b.gain_db > 4.0 && b.freq_hz >= 180.0 {
                    issues.push(format!(
                        "Band {} boomy low shelf (+{:.1} dB @ {})",
                        b.band, b.gain_db, freq
                    ));
                }
            }
        }
    }

    if is_vocal && !has_low_cut {
        issues.push("Vocal track has no low cut (rumble/mic handling noise can muddy the mix)".into());
    }
    issues
}

pub fn band_response_db(band: &EqBand, freq_hz: f64) -> f64 {
    if !band.on || freq_hz <= 0.0 || band.freq_hz <= 0.0 {
        return 0.0;
    }
    let ratio = freq_hz / band.freq_hz;
    match band.filter_type {
        EqFilterType::Bell => {
            if band.gain_db.abs() < 1e-4 {
                return 0.0;
            }
            let oct = ratio.log2();
            let bw = (1.4 / band.q.max(0.2)).max(0.15);
            band.gain_db / (1.0 + (oct / (bw * 0.5)).powi(2))
        }
        EqFilterType::Notch => {
            let oct = ratio.log2();
            let bw = (0.8 / band.q.max(0.5)).max(0.08);
            -24.0 / (1.0 + (oct / (bw * 0.35)).powi(2))
        }
        EqFilterType::LowShelf => {
            let x = (ratio.log2() * (band.q * 2.0).max(1.2)).clamp(-30.0, 30.0);
            band.gain_db / (1.0 + x.exp())
        }
        EqFilterType::HighShelf => {
            let x = (-ratio.log2() * (band.q * 2.0).max(1.2)).clamp(-30.0, 30.0);
            band.gain_db / (1.0 + x.exp())
        }
        EqFilterType::LowCut | EqFilterType::LowCut48 => {
            if ratio >= 1.0 {
                return 0.0;
            }
            let slope = if band.filter_type == EqFilterType::LowCut48 { 48.0 } else { 12.0 };
            let oct_below = -ratio.log2();
            (-slope * oct_below + 3.0 / (1.0 + oct_below * 4.0) - 3.0).max(-36.0)
        }
        EqFilterType::HighCut | EqFilterType::HighCut48 => {
            if ratio <= 1.0 {
                return 0.0;
            }
            let slope = if band.filter_type == EqFilterType::HighCut48 { 48.0 } else { 12.0 };
            let oct_above = ratio.log2();
            (-slope * oct_above + 3.0 / (1.0 + oct_above * 4.0) - 3.0).max(-36.0)
        }
    }
}

pub fn evaluate_curve(bands: &[EqBand], freqs_hz: &[f64]) -> Vec<f64> {
    freqs_hz
        .iter()
        .map(|&f| round_n(bands.iter().map(|b| band_response_db(b, f)).sum(), 2))
        .collect()
}

pub fn diagnose_session(snapshot: &SessionSnapshot) -> Vec<DiagnosticItem> {
    let mut findings = Vec::new();

    for tr in &snapshot.tracks {
        if playback_utility_re().is_match(&tr.name)
            && !smpte_re().is_match(&tr.name)
            && tr.output.route_type == "Master"
            && !tr.mute
        {
            findings.push(DiagnosticItem {
                severity: "critical".into(),
                track: tr.name.clone(),
                code: "click_on_main".into(),
                message: format!("\"{}\" is routed to Main speakers — the congregation will hear it.", tr.name),
            });
        }

        if smpte_re().is_match(&tr.name) && !tr.mute && tr.output.route_type == "Master" {
            findings.push(DiagnosticItem {
                severity: "critical".into(),
                track: tr.name.clone(),
                code: "smpte_unmuted".into(),
                message: format!("\"{}\" is unmuted on Main — SMPTE sounds like harsh digital screech.", tr.name),
            });
        }

        if tr.folder == FolderKey::Playback && tr.input.route_type != "No Input" {
            findings.push(DiagnosticItem {
                severity: "warning".into(),
                track: tr.name.clone(),
                code: "playback_has_input".into(),
                message: format!(
                    "Playback track \"{}\" has input \"{} {}\" instead of No Input.",
                    tr.name, tr.input.route_type, tr.input.channel
                ),
            });
        }

        if tr.input.route_type == "Ext. In"
            && tr.monitoring == MonitorMode::Off
            && !tr.record_arm
            && !tr.mute
        {
            findings.push(DiagnosticItem {
                severity: "warning".into(),
                track: tr.name.clone(),
                code: "live_mic_silent".into(),
                message: format!(
                    "Live input \"{}\" (In {}) has monitoring Off and is unarmed, so it will be silent.",
                    tr.name, tr.input.channel
                ),
            });
        }

        if tr.volume_db > 3.5 && !tr.mute {
            findings.push(DiagnosticItem {
                severity: "warning".into(),
                track: tr.name.clone(),
                code: "fader_too_hot".into(),
                message: format!("\"{}\" fader is pushed very hot (+{:.1} dB).", tr.name, tr.volume_db),
            });
        }

        if tr.meter.clipping {
            findings.push(DiagnosticItem {
                severity: "critical".into(),
                track: tr.name.clone(),
                code: "track_clipping".into(),
                message: format!("\"{}\" is clipping on its output meter.", tr.name),
            });
        }

        if tr.pan.abs() > 0.6 && (low_end_re().is_match(&tr.name) || vocal_re().is_match(&tr.name)) {
            findings.push(DiagnosticItem {
                severity: "warning".into(),
                track: tr.name.clone(),
                code: "core_track_hard_panned".into(),
                message: format!(
                    "\"{}\" is panned far to one side ({:+.2}); keep core bass/kick/lead vocals near centre.",
                    tr.name, tr.pan
                ),
            });
        }

        for issue in diagnose_eq(tr.eq.as_ref(), &tr.name) {
            findings.push(DiagnosticItem {
                severity: "warning".into(),
                track: tr.name.clone(),
                code: "eq_problem".into(),
                message: issue,
            });
        }
    }

    for ret in &snapshot.returns {
        if ret.volume_db > 2.0 && !ret.mute {
            findings.push(DiagnosticItem {
                severity: "warning".into(),
                track: ret.name.clone(),
                code: "return_too_hot".into(),
                message: format!(
                    "Shared effect \"{}\" is pushed hot (+{:.1} dB) and may wash out the mix.",
                    ret.name, ret.volume_db
                ),
            });
        }
    }

    if snapshot.master.meter.clipping {
        findings.push(DiagnosticItem {
            severity: "critical".into(),
            track: "Master".into(),
            code: "master_clipping".into(),
            message: "Main output is clipping — pull track faders down together to restore headroom.".into(),
        });
    }

    findings
}
