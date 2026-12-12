//! Native zero-panic audio DSP engine: WAV/AIFF reading, loudness, envelopes, BPM, chroma key, 24-bit mixdown, vendor .als.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use flate2::read::GzDecoder;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{NaveMixError, Result};
use crate::models::round_n;
use crate::parts::{clean_stem_name, detect_stereo_pairs, plan_parts};
use crate::storage::user_home_dir;

const AUDIO_EXTENSIONS: &[&str] = &["wav", "wave", "aif", "aiff", "aifc", "mp3", "m4a", "flac", "ogg"];
const MEASURABLE_EXTENSIONS: &[&str] = &["wav", "wave", "aif", "aiff", "aifc"];
const MAX_SCAN_DEPTH: usize = 3;
const MAX_SCAN_FILES: usize = 200;
const WINDOW_SECONDS: f64 = 0.4;
const SILENT_DBFS: f64 = -60.0;
const PEAK_TARGET_DBFS: f64 = -1.0;

const KK_MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const KK_MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
const NOTE_NAMES: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

fn click_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(click|metronome)\b").expect("valid regex"))
}

fn non_musical_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(click|metronome|guide|cues?|count|smpte|timecode|ltc|crowd|room\s*mic)\b")
            .expect("valid regex")
    })
}

fn instrument_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(drums?|kick|snare|tom|hat|overhead|perc|shaker|tamb|bass|gtr|guitar|acoustic|electric|piano|organ|keys?|synth|pad|strings?|horns?|brass|loops?|fx|click|guide|smpte)\b")
            .expect("valid regex")
    })
}

fn backing_vocal_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(bgv|bv|backing|harm|choir|soprano|alto|tenor)\b").expect("valid regex"))
}

fn pitched_stem_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(piano|keys?|organ|pad|synth|strings?|acoustic|electric|gtr|guitar|bass)\b")
            .expect("valid regex")
    })
}

fn has_ext(path: &Path, allowed: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| allowed.contains(&s.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct AudioHeader {
    pub container: &'static str,
    pub is_float: bool,
    pub channels: u16,
    pub rate: u32,
    pub bits: u16,
    pub big_endian: bool,
    pub offset: u64,
    pub length: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AudioMetrics {
    pub file_id: String,
    pub path: String,
    pub format: String,
    pub measured: bool,
    pub seconds: f64,
    pub channels: u16,
    pub sample_rate: u32,
    pub bits: u16,
    pub silent: bool,
    pub clipping: bool,
    pub peak_dbfs: Option<f64>,
    pub active_rms_dbfs: Option<f64>,
    pub loud_p90_dbfs: Option<f64>,
    pub sounding_pct: i32,
    pub problem: Option<String>,
}

fn allowed_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(h) = fs::canonicalize(user_home_dir()) {
        roots.push(h);
    }
    let vols = PathBuf::from("/Volumes");
    if let Ok(v) = fs::canonicalize(&vols) {
        roots.push(v);
    }
    if let Ok(extra) = crate::config_var("ALLOWED_ROOTS") {
        for part in std::env::split_paths(&extra) {
            if let Ok(c) = fs::canonicalize(&part) {
                roots.push(c);
            }
        }
    }
    roots
}

pub fn is_path_allowed(path: &Path) -> bool {
    let Ok(resolved) = fs::canonicalize(path) else {
        return false;
    };
    allowed_roots().iter().any(|root| resolved.starts_with(root))
}

fn shortcut_roots() -> Vec<Value> {
    let home = user_home_dir();
    let candidates = [
        ("Home", home.clone()),
        ("Music", home.join("Music")),
        ("Desktop", home.join("Desktop")),
        ("Downloads", home.join("Downloads")),
        ("Documents", home.join("Documents")),
    ];
    let mut out = Vec::new();
    for (label, p) in candidates {
        if p.is_dir() {
            out.push(json!({ "label": label, "path": p.to_string_lossy() }));
        }
    }
    if let Ok(entries) = fs::read_dir("/Volumes") {
        let mut vols: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && !p.file_name().and_then(|n| n.to_str()).unwrap_or("").starts_with('.'))
            .collect();
        vols.sort();
        for v in vols {
            let label = v.file_name().and_then(|n| n.to_str()).unwrap_or("Volume");
            out.push(json!({ "label": label, "path": v.to_string_lossy() }));
        }
    }
    out
}

fn checked_folder(path: Option<&str>) -> Result<PathBuf> {
    let target = match path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => {
            if let Some(rest) = p.strip_prefix("~/") {
                user_home_dir().join(rest)
            } else if p == "~" {
                user_home_dir()
            } else {
                PathBuf::from(p)
            }
        }
        None => {
            let music = user_home_dir().join("Music");
            if music.is_dir() { music } else { user_home_dir() }
        }
    };
    let resolved = fs::canonicalize(&target)
        .map_err(|_| NaveMixError::Audio(format!("That folder doesn't exist: {}", target.display())))?;
    if !is_path_allowed(&resolved) {
        return Err(NaveMixError::Audio(
            "NaveMix can only look inside your home folder and attached drives.".into(),
        ));
    }
    if !resolved.is_dir() {
        return Err(NaveMixError::Audio(format!("Not a folder: {}", target.display())));
    }
    Ok(resolved)
}

pub fn browse_folder(path: Option<&str>) -> Result<Value> {
    let folder = checked_folder(path)?;
    let home = fs::canonicalize(user_home_dir()).unwrap_or_else(|_| user_home_dir());
    let display = if let Ok(rel) = folder.strip_prefix(&home) {
        if rel.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rel.to_string_lossy())
        }
    } else {
        folder.to_string_lossy().to_string()
    };

    let entries = fs::read_dir(&folder)
        .map_err(|_| NaveMixError::Audio(format!("Permission denied opening {}.", folder.display())))?;
    let mut items: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    items.sort_by(|a, b| {
        a.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .cmp(
                &b.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase(),
            )
    });

    let mut folders = Vec::new();
    let mut audio = Vec::new();
    for entry in items {
        let name = entry.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.is_empty() || name.starts_with('.') {
            continue;
        }
        if entry.is_dir() {
            let audio_count = fs::read_dir(&entry)
                .map(|rd| {
                    rd.flatten()
                        .filter(|c| {
                            let p = c.path();
                            p.is_file()
                                && has_ext(&p, AUDIO_EXTENSIONS)
                                && !p.file_name().and_then(|n| n.to_str()).unwrap_or("").starts_with('.')
                        })
                        .count()
                })
                .unwrap_or(0);
            folders.push(json!({ "name": name, "path": entry.to_string_lossy(), "audio": audio_count }));
        } else if entry.is_file() && has_ext(&entry, AUDIO_EXTENSIONS) {
            audio.push(name.to_string());
        }
    }

    let parent = folder
        .parent()
        .filter(|p| *p != folder && is_path_allowed(p))
        .map(|p| p.to_string_lossy().to_string());

    Ok(json!({
        "path": folder.to_string_lossy(),
        "display": display,
        "name": folder.file_name().and_then(|s| s.to_str()).unwrap_or(""),
        "parent": parent,
        "roots": shortcut_roots(),
        "folders": folders,
        "audio": audio,
    }))
}

pub fn scan_folder(path: &str) -> Result<(PathBuf, Vec<(String, PathBuf)>)> {
    let folder = checked_folder(Some(path))?;
    let folder_name = folder
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Stems")
        .to_string();
    let mut found = Vec::new();

    fn walk(
        base: &Path,
        dir: &Path,
        folder_name: &str,
        depth: usize,
        found: &mut Vec<(String, PathBuf)>,
    ) {
        if found.len() >= MAX_SCAN_FILES {
            return;
        }
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        let mut children: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        children.sort_by(|a, b| {
            a.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .cmp(
                    &b.file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase(),
                )
        });
        for child in children {
            let name = child.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            if child.is_dir() && depth < MAX_SCAN_DEPTH {
                walk(base, &child, folder_name, depth + 1, found);
            } else if child.is_file() && has_ext(&child, AUDIO_EXTENSIONS) {
                let rel = child
                    .strip_prefix(base)
                    .unwrap_or(&child)
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push((format!("{folder_name}/{rel}"), child));
                if found.len() >= MAX_SCAN_FILES {
                    return;
                }
            }
        }
    }

    walk(&folder, &folder, &folder_name, 0, &mut found);
    Ok((folder, found))
}

fn db(linear: f64) -> f64 {
    if linear <= 1e-12 {
        f64::NEG_INFINITY
    } else {
        20.0 * linear.log10()
    }
}

fn decode_ieee_extended80(buf: &[u8; 10]) -> u32 {
    let expon = u16::from_be_bytes([buf[0], buf[1]]) & 0x7FFF;
    let hi_mant = u32::from_be_bytes([buf[2], buf[3], buf[4], buf[5]]);
    let lo_mant = u32::from_be_bytes([buf[6], buf[7], buf[8], buf[9]]);
    if expon == 0 && hi_mant == 0 && lo_mant == 0 {
        return 0;
    }
    let val = (hi_mant as f64) * 2_f64.powi(expon as i32 - 16383 - 31)
        + (lo_mant as f64) * 2_f64.powi(expon as i32 - 16383 - 63);
    val.round().max(0.0) as u32
}

fn parse_wav_header(path: &Path) -> Result<AudioHeader> {
    let file_size = fs::metadata(path)?.len();
    let mut fh = File::open(path)?;
    let mut riff = [0u8; 12];
    fh.read_exact(&mut riff)
        .map_err(|_| NaveMixError::Audio("not a WAV file".into()))?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(NaveMixError::Audio("not a WAV file".into()));
    }

    let mut fmt: Option<(u16, u32, u16, bool)> = None;
    loop {
        let mut hdr = [0u8; 8];
        if fh.read_exact(&mut hdr).is_err() {
            break;
        }
        let chunk_id = &hdr[0..4];
        let chunk_size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        let pos = fh.stream_position()?;

        if chunk_id == b"fmt " {
            let read_len = chunk_size.min(64) as usize;
            let mut body = vec![0u8; read_len];
            fh.read_exact(&mut body)
                .map_err(|_| NaveMixError::Audio("truncated WAV format chunk".into()))?;
            if body.len() < 16 {
                return Err(NaveMixError::Audio("truncated WAV format chunk".into()));
            }
            let mut audio_fmt = u16::from_le_bytes([body[0], body[1]]);
            let channels = u16::from_le_bytes([body[2], body[3]]);
            let rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            let bits = u16::from_le_bytes([body[14], body[15]]);
            if audio_fmt == 0xFFFE && body.len() >= 26 {
                audio_fmt = u16::from_le_bytes([body[24], body[25]]);
            }
            let is_float = match audio_fmt {
                1 => false,
                3 => true,
                _ => return Err(NaveMixError::Audio("compressed WAV".into())),
            };
            fmt = Some((channels, rate, bits, is_float));
        } else if chunk_id == b"data" {
            let (channels, rate, bits, is_float) = fmt
                .ok_or_else(|| NaveMixError::Audio("WAV data before fmt chunk".into()))?;
            let actual_len = chunk_size.min(file_size.saturating_sub(pos));
            return Ok(AudioHeader {
                container: "WAV",
                is_float,
                channels,
                rate,
                bits,
                big_endian: false,
                offset: pos,
                length: actual_len,
            });
        }
        let next_pos = pos + chunk_size + (chunk_size & 1);
        if fh.seek(SeekFrom::Start(next_pos)).is_err() {
            break;
        }
    }
    Err(NaveMixError::Audio("WAV file has no audio data".into()))
}

fn parse_aiff_header(path: &Path) -> Result<AudioHeader> {
    let file_size = fs::metadata(path)?.len();
    let mut fh = File::open(path)?;
    let mut form = [0u8; 12];
    fh.read_exact(&mut form)
        .map_err(|_| NaveMixError::Audio("not an AIFF file".into()))?;
    if &form[0..4] != b"FORM" || (&form[8..12] != b"AIFF" && &form[8..12] != b"AIFC") {
        return Err(NaveMixError::Audio("not an AIFF file".into()));
    }
    let is_aifc = &form[8..12] == b"AIFC";
    let mut comm: Option<(u16, u32, u16, bool, bool)> = None;

    loop {
        let mut hdr = [0u8; 8];
        if fh.read_exact(&mut hdr).is_err() {
            break;
        }
        let chunk_id = &hdr[0..4];
        let chunk_size = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        let pos = fh.stream_position()?;

        if chunk_id == b"COMM" {
            let read_len = chunk_size.min(64) as usize;
            let mut body = vec![0u8; read_len];
            fh.read_exact(&mut body)
                .map_err(|_| NaveMixError::Audio("truncated AIFF COMM chunk".into()))?;
            if body.len() < 18 {
                return Err(NaveMixError::Audio("truncated AIFF COMM chunk".into()));
            }
            let channels = u16::from_be_bytes([body[0], body[1]]);
            let bits = u16::from_be_bytes([body[6], body[7]]);
            let mut ext80 = [0u8; 10];
            ext80.copy_from_slice(&body[8..18]);
            let rate = decode_ieee_extended80(&ext80);
            let mut is_float = false;
            let mut big_endian = true;
            if is_aifc && body.len() >= 22 {
                match &body[18..22] {
                    b"NONE" => {}
                    b"sowt" => big_endian = false,
                    b"fl32" | b"FL32" => is_float = true,
                    _ => return Err(NaveMixError::Audio("compressed AIFF".into())),
                }
            }
            comm = Some((channels, rate, bits, is_float, big_endian));
        } else if chunk_id == b"SSND" {
            let (channels, rate, bits, is_float, big_endian) = comm
                .ok_or_else(|| NaveMixError::Audio("AIFF sound data before COMM chunk".into()))?;
            let mut ssnd = [0u8; 8];
            fh.read_exact(&mut ssnd)?;
            let ssnd_off = u32::from_be_bytes([ssnd[0], ssnd[1], ssnd[2], ssnd[3]]) as u64;
            let data_pos = pos + 8 + ssnd_off;
            let data_len = chunk_size
                .saturating_sub(8 + ssnd_off)
                .min(file_size.saturating_sub(data_pos));
            return Ok(AudioHeader {
                container: "AIFF",
                is_float,
                channels,
                rate,
                bits,
                big_endian,
                offset: data_pos,
                length: data_len,
            });
        }
        let next_pos = pos + chunk_size + (chunk_size & 1);
        if fh.seek(SeekFrom::Start(next_pos)).is_err() {
            break;
        }
    }
    Err(NaveMixError::Audio("AIFF file has no audio data".into()))
}

pub fn parse_header(path: &Path) -> Result<AudioHeader> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "wav" | "wave" => parse_wav_header(path),
        "aif" | "aiff" | "aifc" => parse_aiff_header(path),
        _ => Err(NaveMixError::Audio(format!("unsupported format (.{ext})"))),
    }
}

fn decode_normalized_samples(raw: &[u8], hdr: &AudioHeader) -> Result<Vec<f64>> {
    if !hdr.is_float {
        match hdr.bits {
            16 => {
                let mut out = Vec::with_capacity(raw.len() / 2);
                for &c in raw.as_chunks::<2>().0 {
                    let v = if hdr.big_endian {
                        i16::from_be_bytes(c)
                    } else {
                        i16::from_le_bytes(c)
                    };
                    out.push(v as f64 / 32768.0);
                }
                Ok(out)
            }
            24 => {
                let mut out = Vec::with_capacity(raw.len() / 3);
                for &c in raw.as_chunks::<3>().0 {
                    let v = if hdr.big_endian {
                        i32::from_be_bytes([c[0], c[1], c[2], 0]) >> 8
                    } else {
                        i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8
                    };
                    out.push(v as f64 / 8_388_608.0);
                }
                Ok(out)
            }
            32 => {
                let mut out = Vec::with_capacity(raw.len() / 4);
                for &c in raw.as_chunks::<4>().0 {
                    let v = if hdr.big_endian {
                        i32::from_be_bytes(c)
                    } else {
                        i32::from_le_bytes(c)
                    };
                    out.push(v as f64 / 2_147_483_648.0);
                }
                Ok(out)
            }
            b => Err(NaveMixError::Audio(format!("{b}-bit int audio not supported"))),
        }
    } else {
        match hdr.bits {
            32 => {
                let mut out = Vec::with_capacity(raw.len() / 4);
                for &c in raw.as_chunks::<4>().0 {
                    let v = if hdr.big_endian {
                        f32::from_be_bytes(c)
                    } else {
                        f32::from_le_bytes(c)
                    };
                    out.push(v as f64);
                }
                Ok(out)
            }
            64 => {
                let mut out = Vec::with_capacity(raw.len() / 8);
                for &c in raw.as_chunks::<8>().0 {
                    let v = if hdr.big_endian {
                        f64::from_be_bytes(c)
                    } else {
                        f64::from_le_bytes(c)
                    };
                    out.push(v);
                }
                Ok(out)
            }
            b => Err(NaveMixError::Audio(format!("{b}-bit float audio not supported"))),
        }
    }
}

fn for_each_window<F>(path: &Path, hdr: &AudioHeader, window_sec: f64, mut cb: F) -> Result<()>
where
    F: FnMut(&[f64]),
{
    let frame_bytes = (hdr.channels as usize) * ((hdr.bits as usize) / 8);
    if frame_bytes == 0 || hdr.rate == 0 {
        return Ok(());
    }
    let frames_per_win = ((hdr.rate as f64) * window_sec).round().max(1.0) as usize;
    let win_bytes = frames_per_win * frame_bytes;
    let mut fh = File::open(path)?;
    fh.seek(SeekFrom::Start(hdr.offset))?;
    let mut remaining = hdr.length as usize;
    let mut buf = vec![0u8; win_bytes.min(remaining.max(frame_bytes))];

    while remaining >= frame_bytes {
        let to_read = buf.len().min(remaining);
        let n = fh.read(&mut buf[..to_read])?;
        if n == 0 {
            break;
        }
        let aligned = n - (n % frame_bytes);
        if aligned == 0 {
            break;
        }
        remaining -= aligned;
        let samples = decode_normalized_samples(&buf[..aligned], hdr)?;
        cb(&samples);
    }
    Ok(())
}

pub fn measure_file(path: &Path, file_id: Option<&str>) -> AudioMetrics {
    let fid = file_id
        .map(str::to_string)
        .unwrap_or_else(|| path.file_name().and_then(|s| s.to_str()).unwrap_or("audio").to_string());

    if !has_ext(path, MEASURABLE_EXTENSIONS) {
        return AudioMetrics {
            file_id: fid,
            path: path.to_string_lossy().to_string(),
            format: path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("AUDIO")
                .to_ascii_uppercase(),
            measured: false,
            seconds: 0.0,
            channels: 0,
            sample_rate: 0,
            bits: 0,
            silent: false,
            clipping: false,
            peak_dbfs: None,
            active_rms_dbfs: None,
            loud_p90_dbfs: None,
            sounding_pct: 0,
            problem: Some("only WAV and AIFF are measured directly".into()),
        };
    }

    let hdr = match parse_header(path) {
        Ok(h) => h,
        Err(e) => {
            return AudioMetrics {
                file_id: fid,
                path: path.to_string_lossy().to_string(),
                format: "AUDIO".into(),
                measured: false,
                seconds: 0.0,
                channels: 0,
                sample_rate: 0,
                bits: 0,
                silent: false,
                clipping: false,
                peak_dbfs: None,
                active_rms_dbfs: None,
                loud_p90_dbfs: None,
                sounding_pct: 0,
                problem: Some(e.to_string()),
            };
        }
    };

    let frame_bytes = (hdr.channels as u64) * ((hdr.bits as u64) / 8).max(1);
    let total_frames = hdr.length / frame_bytes.max(1);
    let seconds = (total_frames as f64) / (hdr.rate.max(1) as f64);
    let fmt = format!(
        "{} {}-bit{}",
        hdr.container,
        hdr.bits,
        if hdr.is_float { " float" } else { "" }
    );

    let mut max_abs = 0.0_f64;
    let mut sounding_dbs = Vec::new();
    let mut sounding_powers = Vec::new();
    let mut total_windows = 0usize;

    let res = for_each_window(path, &hdr, WINDOW_SECONDS, |samples| {
        if samples.is_empty() {
            return;
        }
        total_windows += 1;
        let mut sq = 0.0_f64;
        for &v in samples {
            let a = v.abs();
            if a > max_abs {
                max_abs = a;
            }
            sq += v * v;
        }
        let mean_sq = sq / (samples.len() as f64);
        let wdb = db(mean_sq.sqrt());
        if wdb > SILENT_DBFS {
            sounding_dbs.push(wdb);
            sounding_powers.push(mean_sq);
        }
    });

    if let Err(e) = res {
        return AudioMetrics {
            file_id: fid,
            path: path.to_string_lossy().to_string(),
            format: fmt,
            measured: false,
            seconds: 0.0,
            channels: hdr.channels,
            sample_rate: hdr.rate,
            bits: hdr.bits,
            silent: false,
            clipping: false,
            peak_dbfs: None,
            active_rms_dbfs: None,
            loud_p90_dbfs: None,
            sounding_pct: 0,
            problem: Some(e.to_string()),
        };
    }

    let peak_db = if max_abs > 0.0 {
        Some(round_n(db(max_abs), 1))
    } else {
        None
    };

    if sounding_dbs.is_empty() {
        return AudioMetrics {
            file_id: fid,
            path: path.to_string_lossy().to_string(),
            format: fmt,
            measured: true,
            seconds: round_n(seconds, 2),
            channels: hdr.channels,
            sample_rate: hdr.rate,
            bits: hdr.bits,
            silent: true,
            clipping: false,
            peak_dbfs: peak_db,
            active_rms_dbfs: None,
            loud_p90_dbfs: None,
            sounding_pct: 0,
            problem: None,
        };
    }

    sounding_dbs.sort_by(|a, b| a.total_cmp(b));
    let p90_idx = ((sounding_dbs.len() as f64) * 0.9)
        .floor()
        .min((sounding_dbs.len() - 1) as f64) as usize;
    let loud_p90 = round_n(sounding_dbs[p90_idx], 1);
    let avg_pow = sounding_powers.iter().sum::<f64>() / (sounding_powers.len() as f64);
    let active_rms = round_n(db(avg_pow.sqrt()), 1);
    let sounding_pct = ((100.0 * sounding_dbs.len() as f64) / (total_windows.max(1) as f64)).round() as i32;

    AudioMetrics {
        file_id: fid,
        path: path.to_string_lossy().to_string(),
        format: fmt,
        measured: true,
        seconds: round_n(seconds, 2),
        channels: hdr.channels,
        sample_rate: hdr.rate,
        bits: hdr.bits,
        silent: false,
        clipping: peak_db.map(|p| p >= -0.1).unwrap_or(false),
        peak_dbfs: peak_db,
        active_rms_dbfs: Some(active_rms),
        loud_p90_dbfs: Some(loud_p90),
        sounding_pct,
        problem: None,
    }
}

pub fn describe_metrics(m: &AudioMetrics) -> String {
    if !m.measured {
        return format!(
            "- \"{}\" — not measured ({})",
            m.file_id,
            m.problem.as_deref().unwrap_or("unreadable")
        );
    }
    let total_s = m.seconds.floor() as u64;
    let ch = match m.channels {
        1 => "mono".to_string(),
        2 => "stereo".to_string(),
        c => format!("{c}ch"),
    };
    let base = format!(
        "- \"{}\" — {}:{:02}, {}, {} kHz {}",
        m.file_id,
        total_s / 60,
        total_s % 60,
        ch,
        m.sample_rate / 1000,
        m.format
    );
    if m.silent {
        return format!("{base}, SILENT (below {:.0} dBFS)", SILENT_DBFS);
    }
    let clip = if m.clipping { " CLIPS" } else { "" };
    format!(
        "{base}, peak {:.1} dBFS, active RMS {:.1} dBFS, loud parts {:.1} dBFS, sounding {}%{}",
        m.peak_dbfs.unwrap_or(-90.0),
        m.active_rms_dbfs.unwrap_or(-90.0),
        m.loud_p90_dbfs.unwrap_or(-90.0),
        m.sounding_pct,
        clip
    )
}

pub fn envelope(path: &Path, window_sec: f64) -> Option<Vec<f64>> {
    let hdr = parse_header(path).ok()?;
    let mut out = Vec::new();
    for_each_window(path, &hdr, window_sec, |samples| {
        if samples.is_empty() {
            out.push(f64::NEG_INFINITY);
            return;
        }
        let sq: f64 = samples.iter().map(|v| v * v).sum();
        out.push(db((sq / samples.len() as f64).sqrt()));
    })
    .ok()?;
    Some(out)
}

pub fn detect_onsets(path: &Path) -> Option<Vec<f64>> {
    let hdr = parse_header(path).ok()?;
    let mut peaks = Vec::new();
    for_each_window(path, &hdr, 0.01, |samples| {
        let p = samples.iter().map(|v| v.abs()).fold(0.0_f64, f64::max);
        peaks.push(p);
    })
    .ok()?;
    let global_max = peaks.iter().copied().fold(0.0_f64, f64::max);
    if global_max < 1e-4 {
        return Some(Vec::new());
    }
    let thresh = global_max * 0.30;
    let mut hits = Vec::new();
    let mut above = false;
    let mut last_t = -1.0_f64;
    for (idx, p) in peaks.into_iter().enumerate() {
        let t = (idx as f64) * 0.01;
        if p >= thresh && !above && (t - last_t) >= 0.10 {
            hits.push(t);
            last_t = t;
            above = true;
        } else if p < thresh * 0.6 {
            above = false;
        }
    }
    Some(hits)
}

pub fn detect_bpm_from_click(path: &Path) -> Option<(f64, bool)> {
    let hits = detect_onsets(path)?;
    if hits.len() < 6 {
        return None;
    }
    let mut gaps: Vec<f64> = hits
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|&g| (0.2..=2.0).contains(&g))
        .collect();
    if gaps.len() < 4 {
        return None;
    }
    gaps.sort_by(|a, b| a.total_cmp(b));
    let median = gaps[gaps.len() / 2];
    let near: Vec<f64> = gaps
        .into_iter()
        .filter(|&g| (g - median).abs() <= median * 0.15)
        .collect();
    if near.is_empty() {
        return None;
    }
    let avg = near.iter().sum::<f64>() / (near.len() as f64);
    let bpm = round_n(60.0 / avg, 1);
    Some((bpm, bpm > 140.0))
}

fn goertzel_power(samples: &[f64], sample_rate: f64, freq_hz: f64) -> f64 {
    let n = samples.len();
    if n == 0 || sample_rate <= 0.0 {
        return 0.0;
    }
    let k = (0.5 + (n as f64 * freq_hz) / sample_rate).floor();
    let omega = (2.0 * PI * k) / (n as f64);
    let coeff = 2.0 * omega.cos();
    let (mut s1, mut s2) = (0.0_f64, 0.0_f64);
    for &x in samples {
        let s0 = x + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0)
}

fn pearson(xs: &[f64; 12], ys: &[f64; 12]) -> f64 {
    let mx = xs.iter().sum::<f64>() / 12.0;
    let my = ys.iter().sum::<f64>() / 12.0;
    let mut num = 0.0;
    let mut dx = 0.0;
    let mut dy = 0.0;
    for i in 0..12 {
        let a = xs[i] - mx;
        let b = ys[i] - my;
        num += a * b;
        dx += a * a;
        dy += b * b;
    }
    let denom = (dx * dy).sqrt();
    if denom <= 1e-12 { 0.0 } else { num / denom }
}

pub fn detect_song_key(stems: &[(String, PathBuf)]) -> Option<Value> {
    let mut pitched: Vec<&(String, PathBuf)> = stems
        .iter()
        .filter(|(n, p)| has_ext(p, MEASURABLE_EXTENSIONS) && pitched_stem_re().is_match(n))
        .collect();
    if pitched.is_empty() {
        pitched = stems
            .iter()
            .filter(|(n, p)| has_ext(p, MEASURABLE_EXTENSIONS) && !non_musical_re().is_match(n))
            .collect();
    }
    if pitched.is_empty() {
        return None;
    }

    let freqs: Vec<(usize, f64)> = (40..76)
        .map(|m| ((m % 12) as usize, 440.0 * 2_f64.powf((m as f64 - 69.0) / 12.0)))
        .collect();

    let mut chroma = [0.0_f64; 12];
    let mut used = Vec::new();

    for (name, path) in pitched.into_iter().take(8) {
        let Ok(hdr) = parse_header(path) else { continue };
        let frame_bytes = (hdr.channels as u64) * ((hdr.bits as u64) / 8).max(1);
        let total_frames = hdr.length / frame_bytes.max(1);
        if total_frames < (hdr.rate as u64) / 4 {
            continue;
        }
        let decim = (hdr.rate / 8000).max(1) as usize;
        let eff_rate = (hdr.rate as f64) / (decim as f64);
        let win_frames = total_frames.min(((hdr.rate as f64) * 0.12) as u64) as usize;
        let n_segs = (total_frames / (win_frames.max(1) as u64)).clamp(1, 20) as usize;
        let seg_step = total_frames.saturating_sub(win_frames as u64) / (n_segs.max(1) as u64);

        let Ok(mut fh) = File::open(path) else { continue };
        let mut buf = vec![0u8; win_frames * (frame_bytes as usize)];
        let mut added = false;

        for s in 0..n_segs {
            let start = (s as u64) * seg_step;
            if fh.seek(SeekFrom::Start(hdr.offset + start * frame_bytes)).is_err() {
                break;
            }
            if fh.read_exact(&mut buf).is_err() {
                continue;
            }
            let Ok(samples) = decode_normalized_samples(&buf, &hdr) else {
                continue;
            };
            let stride = (hdr.channels as usize).max(1) * decim;
            let mono: Vec<f64> = samples.iter().step_by(stride).copied().collect();
            if mono.len() < 32 {
                continue;
            }
            let rms = (mono.iter().map(|v| v * v).sum::<f64>() / mono.len() as f64).sqrt();
            if db(rms) < -45.0 {
                continue;
            }
            let mut seg_c = [0.0_f64; 12];
            for &(pc, freq) in &freqs {
                seg_c[pc] += goertzel_power(&mono, eff_rate, freq).sqrt();
            }
            let sum_e: f64 = seg_c.iter().sum();
            if sum_e > 1e-9 {
                for i in 0..12 {
                    chroma[i] += seg_c[i] / sum_e;
                }
                added = true;
            }
        }
        if added {
            used.push(name.clone());
        }
    }

    if used.is_empty() || chroma.iter().sum::<f64>() <= 1e-9 {
        return None;
    }

    let mut scores: Vec<(f64, String, &'static str, &'static str)> = Vec::with_capacity(24);
    for (ti, tonic) in NOTE_NAMES.iter().enumerate() {
        let mut rot = [0.0_f64; 12];
        for i in 0..12 {
            rot[i] = chroma[(ti + i) % 12];
        }
        scores.push((pearson(&rot, &KK_MAJOR), format!("{tonic} major"), tonic, "major"));
        scores.push((pearson(&rot, &KK_MINOR), format!("{tonic} minor"), tonic, "minor"));
    }
    scores.sort_by(|a, b| b.0.total_cmp(&a.0));
    let best = &scores[0];
    let runner = &scores[1];
    Some(json!({
        "key": best.1,
        "tonic": best.2,
        "mode": best.3,
        "confidence_gap": round_n(best.0 - runner.0, 3),
        "clear": (best.0 - runner.0) >= 0.08,
        "runner_up": runner.1,
        "stems": used,
    }))
}

fn fmt_mmss(sec: usize) -> String {
    format!("{}:{:02}", sec / 60, sec % 60)
}

pub fn analyze_song_stems(stems: &[(String, PathBuf)]) -> String {
    if stems.is_empty() {
        return "No stems available to listen to.".into();
    }
    let mut envelopes: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    let mut unreadable = Vec::new();
    let mut max_len = 0usize;
    let mut bpm_info: Option<(f64, bool)> = None;

    for (name, path) in stems {
        if !has_ext(path, MEASURABLE_EXTENSIONS) {
            unreadable.push(name.clone());
            continue;
        }
        let Some(env) = envelope(path, 1.0) else {
            unreadable.push(name.clone());
            continue;
        };
        max_len = max_len.max(env.len());
        let mut non_silent: Vec<f64> = env.iter().copied().filter(|&v| v > SILENT_DBFS).collect();
        if non_silent.is_empty() {
            envelopes.insert(name.clone(), vec![false; env.len()]);
        } else {
            non_silent.sort_by(|a, b| a.total_cmp(b));
            let p90 = non_silent[((non_silent.len() as f64) * 0.9).min((non_silent.len() - 1) as f64) as usize];
            let thresh = (p90 - 15.0).max(SILENT_DBFS);
            envelopes.insert(name.clone(), env.into_iter().map(|v| v >= thresh).collect());
        }
        if bpm_info.is_none() && click_re().is_match(name) {
            bpm_info = detect_bpm_from_click(path);
        }
    }

    if envelopes.is_empty() {
        return "Couldn't read any WAV or AIFF stems for this song.".into();
    }

    let mut lines = vec![format!("Listened to {} stems ({} long).", envelopes.len(), fmt_mmss(max_len))];
    if let Some((bpm, half_hint)) = bpm_info {
        let extra = if half_hint {
            format!(" (or {:.1} BPM half-time)", bpm / 2.0)
        } else {
            String::new()
        };
        lines.push(format!("Tempo from click: about {bpm} BPM{extra}."));
    }

    lines.push("\nWhen each part sounds:".into());
    let mut musical: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    let mut voices: Vec<(String, usize)> = Vec::new();

    for (name, flags) in &envelopes {
        let mut bridged = flags.clone();
        let mut i = 0;
        while i < bridged.len() {
            if !bridged[i] {
                let s = i;
                while i < bridged.len() && !bridged[i] {
                    i += 1;
                }
                if s > 0 && i < bridged.len() && (i - s) <= 4 {
                    for slot in &mut bridged[s..i] {
                        *slot = true;
                    }
                }
            } else {
                i += 1;
            }
        }
        let mut runs = Vec::new();
        let mut i = 0;
        while i < bridged.len() {
            if bridged[i] {
                let s = i;
                while i < bridged.len() && bridged[i] {
                    i += 1;
                }
                if (i - s) >= 2 {
                    runs.push((s, i));
                }
            } else {
                i += 1;
            }
        }

        if runs.is_empty() {
            lines.push(format!("  {name}: silent"));
        } else if runs.len() == 1 && runs[0].0 <= 5 && max_len.saturating_sub(runs[0].1) <= 5 {
            lines.push(format!("  {name}: the whole song"));
        } else {
            let spans: Vec<String> = runs
                .iter()
                .take(8)
                .map(|(a, b)| format!("{}-{}", fmt_mmss(*a), fmt_mmss(*b)))
                .collect();
            lines.push(format!("  {name}: {}", spans.join(", ")));
        }

        if !non_musical_re().is_match(name) {
            let mut padded = bridged.clone();
            padded.resize(max_len, false);
            musical.insert(name.clone(), padded);
            if !instrument_re().is_match(name) {
                voices.push((name.clone(), bridged.iter().filter(|&&b| b).count()));
            }
        }
    }

    if !musical.is_empty() && max_len > 0 {
        let mut raw_secs: Vec<(usize, usize, BTreeSet<String>)> = Vec::new();
        let mut cur_set: Option<BTreeSet<String>> = None;
        let mut cur_start = 0usize;
        for sec in 0..max_len {
            let active: BTreeSet<String> = musical
                .iter()
                .filter(|(_, arr)| arr.get(sec).copied().unwrap_or(false))
                .map(|(n, _)| n.clone())
                .collect();
            if cur_set.as_ref() != Some(&active) {
                if let Some(prev) = cur_set.take() {
                    raw_secs.push((cur_start, sec, prev));
                }
                cur_set = Some(active);
                cur_start = sec;
            }
        }
        if let Some(prev) = cur_set {
            raw_secs.push((cur_start, max_len, prev));
        }
        let mut merged: Vec<(usize, usize, BTreeSet<String>)> = Vec::new();
        for (a, b, sset) in raw_secs {
            if let Some(last) = merged.last_mut()
                && ((b - a) < 6 || last.2 == sset)
            {
                last.1 = b;
                continue;
            }
            merged.push((a, b, sset));
        }
        let non_empty: Vec<_> = merged.into_iter().filter(|m| !m.2.is_empty()).collect();
        if !non_empty.is_empty() {
            lines.push("\nSections (parts entering/exiting):".into());
            let mut prev = BTreeSet::new();
            for (a, b, sset) in non_empty.into_iter().take(20) {
                let entered: Vec<String> = sset.difference(&prev).cloned().collect();
                let exited: Vec<String> = prev.difference(&sset).cloned().collect();
                let mut notes = Vec::new();
                if !entered.is_empty() {
                    notes.push(format!("in: {}", entered.join(", ")));
                }
                if !exited.is_empty() {
                    notes.push(format!("out: {}", exited.join(", ")));
                }
                if !notes.is_empty() {
                    lines.push(format!("  {}-{}  {}", fmt_mmss(a), fmt_mmss(b), notes.join("; ")));
                }
                prev = sset;
            }
        }
    }

    if !voices.is_empty() && max_len > 0 {
        voices.sort_by_key(|a| std::cmp::Reverse(a.1));
        let pcts: Vec<String> = voices
            .iter()
            .map(|(n, s)| format!("{n} {}%", ((100.0 * *s as f64) / max_len as f64).round() as i32))
            .collect();
        lines.push(format!("\nVoices (sounding share): {}.", pcts.join(", ")));
        let lead = voices
            .iter()
            .find(|(n, _)| !backing_vocal_re().is_match(n))
            .unwrap_or(&voices[0]);
        lines.push(format!("Likely lead vocal: {}.", lead.0));
    }

    if !unreadable.is_empty() {
        lines.push(format!("\nCouldn't listen to: {} (WAV/AIFF only).", unreadable.join(", ")));
    }
    lines.join("\n")
}

/// Sum multiple stems [(path, gain_db, pan_side -1/0/1)] into one peak-safe 24-bit stereo WAV.
pub fn mixdown_stems(sources: &[(PathBuf, f64, i8)], out_path: &Path) -> Result<Value> {
    if sources.is_empty() {
        return Err(NaveMixError::Audio("No source stems provided for mixdown.".into()));
    }
    let mut headers = Vec::with_capacity(sources.len());
    for (p, _, _) in sources {
        headers.push(parse_header(p)?);
    }
    let rate = headers[0].rate;
    for h in &headers[1..] {
        if h.rate != rate {
            return Err(NaveMixError::Audio(format!(
                "Cannot mix stems with mismatched sample rates ({rate} Hz vs {} Hz).",
                h.rate
            )));
        }
    }

    let max_frames = headers
        .iter()
        .map(|h| (h.length / ((h.channels as u64) * ((h.bits as u64) / 8).max(1)).max(1)) as usize)
        .max()
        .unwrap_or(0);

    let mut left = vec![0.0_f64; max_frames];
    let mut right = vec![0.0_f64; max_frames];

    for ((path, gain_db, side), hdr) in sources.iter().zip(&headers) {
        let lin_gain = 10_f64.powf(gain_db / 20.0);
        let mut fh = File::open(path)?;
        fh.seek(SeekFrom::Start(hdr.offset))?;
        let mut raw = vec![0u8; hdr.length as usize];
        fh.read_exact(&mut raw)?;
        let samples = decode_normalized_samples(&raw, hdr)?;
        let ch = (hdr.channels as usize).max(1);
        let n_frames = (samples.len() / ch).min(max_frames);

        if ch == 1 {
            let l_w = if *side <= 0 { 1.0 } else { 0.0 };
            let r_w = if *side >= 0 { 1.0 } else { 0.0 };
            for i in 0..n_frames {
                let v = samples[i] * lin_gain;
                left[i] += v * l_w;
                right[i] += v * r_w;
            }
        } else {
            for i in 0..n_frames {
                let base = i * ch;
                let vl = samples[base] * lin_gain;
                let vr = samples[base + 1] * lin_gain;
                if *side < 0 {
                    left[i] += 0.5 * (vl + vr);
                } else if *side > 0 {
                    right[i] += 0.5 * (vl + vr);
                } else {
                    left[i] += vl;
                    right[i] += vr;
                }
            }
        }
    }

    let peak = left
        .iter()
        .chain(right.iter())
        .map(|v| v.abs())
        .fold(0.0_f64, f64::max);
    let target_lin = 10_f64.powf(PEAK_TARGET_DBFS / 20.0);
    let (scale, scale_db) = if peak > 1e-9 {
        let s = target_lin / peak;
        (s, round_n(db(s), 2))
    } else {
        (1.0, 0.0)
    };

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let full24 = ((1i32 << 23) - 1) as f64;
    let data_bytes = (max_frames * 6) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);

    let mut out = File::create(out_path)?;
    // Standard 44-byte 24-bit stereo PCM WAV header
    out.write_all(b"RIFF")?;
    out.write_all(&riff_size.to_le_bytes())?;
    out.write_all(b"WAVE")?;
    out.write_all(b"fmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?; // PCM
    out.write_all(&2u16.to_le_bytes())?; // stereo
    out.write_all(&rate.to_le_bytes())?;
    out.write_all(&(rate * 6).to_le_bytes())?; // byte rate
    out.write_all(&6u16.to_le_bytes())?; // block align
    out.write_all(&24u16.to_le_bytes())?; // bits per sample
    out.write_all(b"data")?;
    out.write_all(&data_bytes.to_le_bytes())?;

    let mut pcm = Vec::with_capacity(max_frames * 6);
    for i in 0..max_frames {
        let li = ((left[i] * scale).clamp(-1.0, 1.0) * full24).round() as i32;
        let ri = ((right[i] * scale).clamp(-1.0, 1.0) * full24).round() as i32;
        let lb = li.to_le_bytes();
        let rb = ri.to_le_bytes();
        pcm.extend_from_slice(&lb[0..3]);
        pcm.extend_from_slice(&rb[0..3]);
    }
    out.write_all(&pcm)?;
    out.sync_all()?;

    Ok(json!({
        "path": out_path.to_string_lossy(),
        "channels": 2,
        "sample_rate": rate,
        "seconds": round_n(max_frames as f64 / rate.max(1) as f64, 2),
        "scale_db": scale_db,
        "clip_gain_compensation_db": round_n(-scale_db, 2),
    }))
}

pub fn find_vendor_als(folder: &Path) -> Option<PathBuf> {
    let direct: Vec<PathBuf> = fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && has_ext(p, &["als"]))
        .collect();
    if direct.len() == 1 {
        return Some(direct[0].clone());
    }
    if direct.len() > 1 {
        return None;
    }
    if let Some(parent) = folder.parent().filter(|p| *p != folder && is_path_allowed(p)) {
        let pals: Vec<PathBuf> = fs::read_dir(parent)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && has_ext(p, &["als"]))
            .collect();
        if pals.len() == 1 {
            return Some(pals[0].clone());
        }
    }
    None
}

pub fn read_vendor_als(path: &Path) -> Option<Value> {
    let raw = fs::read(path).ok()?;
    let xml_str = if raw.len() >= 2 && raw[0] == 0x1F && raw[1] == 0x8B {
        let mut decoder = GzDecoder::new(&raw[..]).take(50 * 1024 * 1024);
        let mut out = String::new();
        decoder.read_to_string(&mut out).ok()?;
        out
    } else if raw.len() <= 50 * 1024 * 1024 {
        String::from_utf8(raw).ok()?
    } else {
        return None;
    };

    let doc = roxmltree::Document::parse(&xml_str).ok()?;
    let root = doc.root_element();
    let creator = root.attribute("Creator").unwrap_or("Ableton Live");
    let live_set = root.children().find(|n| n.has_tag_name("LiveSet"))?;

    // Tempo from MasterTrack Tempo Manual or FloatEvent
    let mut tempo: Option<f64> = None;
    if let Some(master) = live_set.descendants().find(|n| n.has_tag_name("MasterTrack"))
        && let Some(tempo_el) = master.descendants().find(|n| n.has_tag_name("Tempo"))
    {
        if let Some(manual) = tempo_el.descendants().find(|n| n.has_tag_name("Manual"))
            && let Some(v) = manual.attribute("Value").and_then(|s| s.parse::<f64>().ok())
        {
            tempo = Some(round_n(v, 1));
        }
        if tempo.is_none()
            && let Some(fe) = tempo_el.descendants().find(|n| n.has_tag_name("FloatEvent"))
            && let Some(v) = fe.attribute("Value").and_then(|s| s.parse::<f64>().ok())
        {
            tempo = Some(round_n(v, 1));
        }
    }

    let mut sections: Vec<(String, f64)> = Vec::new();
    for loc in live_set.descendants().filter(|n| n.has_tag_name("Locator")) {
        let name = loc
            .children()
            .find(|n| n.has_tag_name("Name"))
            .and_then(|n| n.attribute("Value"))
            .unwrap_or("")
            .to_string();
        let time = loc
            .children()
            .find(|n| n.has_tag_name("Time"))
            .and_then(|n| n.attribute("Value"))
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        sections.push((name, time));
    }
    sections.sort_by(|a, b| a.1.total_cmp(&b.1));

    let mut tracks = Vec::new();
    if let Some(tracks_el) = live_set.children().find(|n| n.has_tag_name("Tracks")) {
        for tr in tracks_el.children().filter(|n| n.has_tag_name("AudioTrack")) {
            let usr = tr
                .descendants()
                .find(|n| n.has_tag_name("UserName"))
                .and_then(|n| n.attribute("Value"))
                .unwrap_or("");
            let eff = tr
                .descendants()
                .find(|n| n.has_tag_name("EffectiveName"))
                .and_then(|n| n.attribute("Value"))
                .unwrap_or("Audio");
            let name = if usr.is_empty() { eff } else { usr };
            let sample = tr
                .descendants()
                .find(|n| n.has_tag_name("FileRef"))
                .and_then(|fr| {
                    fr.children()
                        .find(|n| n.has_tag_name("Name"))
                        .and_then(|n| n.attribute("Value"))
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            fr.children()
                                .find(|n| n.has_tag_name("RelativePath"))
                                .and_then(|n| n.attribute("Value"))
                        })
                })
                .map(|s| Path::new(s).file_name().and_then(|n| n.to_str()).unwrap_or(s).to_string());
            tracks.push(json!({ "name": name, "sample": sample }));
        }
    }

    Some(json!({
        "file": path.file_name().and_then(|s| s.to_str()).unwrap_or("vendor.als"),
        "creator": creator,
        "tempo": tempo,
        "sections": sections,
        "tracks": tracks,
    }))
}

pub fn analyze_import_folder(folder_path: &str) -> Result<Value> {
    let (folder, scanned) = scan_folder(folder_path)?;
    if scanned.is_empty() {
        return Err(NaveMixError::Audio(format!(
            "No audio files found inside \"{}\".",
            folder.file_name().and_then(|s| s.to_str()).unwrap_or("folder")
        )));
    }
    let folder_name = folder
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Stems")
        .to_string();

    let mut metrics_list = Vec::new();
    let mut file_map: BTreeMap<String, String> = BTreeMap::new();
    let mut songs_grouped: BTreeMap<String, Vec<(String, PathBuf)>> = BTreeMap::new();

    for (fid, fpath) in &scanned {
        file_map.insert(fid.clone(), fpath.to_string_lossy().to_string());
        metrics_list.push(measure_file(fpath, Some(fid)));
        let rel = fpath.strip_prefix(&folder).unwrap_or(fpath);
        let comps: Vec<_> = rel.components().collect();
        let song_name = if comps.len() > 1 {
            comps[0].as_os_str().to_string_lossy().to_string()
        } else {
            folder_name.clone()
        };
        songs_grouped
            .entry(song_name)
            .or_default()
            .push((fid.clone(), fpath.clone()));
    }

    let mut song_plans = Vec::new();
    let mut report_lines = vec![format!(
        "Scanned folder \"{}\" ({} audio files):",
        folder_name,
        scanned.len()
    )];
    for m in &metrics_list {
        report_lines.push(describe_metrics(m));
    }

    for (song_name, items) in songs_grouped {
        let fids: Vec<String> = items.iter().map(|(f, _)| f.clone()).collect();
        let parts = plan_parts(&fids);
        let pans = detect_stereo_pairs(&fids);
        let stems_for_key: Vec<(String, PathBuf)> = items
            .iter()
            .map(|(f, p)| (clean_stem_name(f), p.clone()))
            .collect();
        let key_guess = detect_song_key(&stems_for_key);

        let mut bpm_guess: Option<f64> = None;
        for (fid, p) in &items {
            if click_re().is_match(&clean_stem_name(fid)) && has_ext(p, MEASURABLE_EXTENSIONS)
                && let Some((bpm, _)) = detect_bpm_from_click(p)
            {
                bpm_guess = Some(bpm);
                break;
            }
        }

        let vendor = items[0]
            .1
            .parent()
            .and_then(find_vendor_als)
            .and_then(|vp| read_vendor_als(&vp));
        if bpm_guess.is_none()
            && let Some(t) = vendor.as_ref().and_then(|v| v.get("tempo")).and_then(Value::as_f64)
        {
            bpm_guess = Some(t);
        }

        report_lines.push(String::new());
        report_lines.push(format!("<song name=\"{song_name}\">"));
        if let Some(bpm) = bpm_guess {
            report_lines.push(format!("  Estimated BPM: {bpm}"));
        }
        if let Some(kg) = &key_guess {
            let clear = kg["clear"].as_bool().unwrap_or(false);
            let clarity = if clear {
                "clear".to_string()
            } else {
                format!("unclear — runner-up {}", kg["runner_up"].as_str().unwrap_or("?"))
            };
            report_lines.push(format!(
                "  Key guess: {} ({clarity})",
                kg["key"].as_str().unwrap_or("?")
            ));
        }
        if let Some(vs) = &vendor {
            let secs: Vec<String> = vs["sections"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .take(12)
                        .filter_map(|s| s.get(0).and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            report_lines.push(format!(
                "  Vendor set ({}): tempo={:?}, sections=[{}]",
                vs["file"].as_str().unwrap_or("set.als"),
                vs["tempo"],
                if secs.is_empty() { "none".into() } else { secs.join(", ") }
            ));
        }
        report_lines.push("  Part tracks:".into());
        let mut parts_obj = serde_json::Map::new();
        for (part, pfids) in &parts {
            report_lines.push(format!("    - {part}: {}", pfids.join(", ")));
            parts_obj.insert(part.clone(), json!(pfids));
        }
        report_lines.push("</song>".into());

        song_plans.push(json!({
            "song": song_name,
            "parts": parts_obj,
            "pans": pans,
            "bpm": bpm_guess,
            "key_guess": key_guess,
            "vendor_set": vendor,
        }));
    }

    Ok(json!({
        "folder_name": folder_name,
        "folder_path": folder.to_string_lossy(),
        "file_map": file_map,
        "metrics": metrics_list,
        "songs": song_plans,
        "report": report_lines.join("\n"),
    }))
}

fn write_mono_wav16(path: &Path, samples: &[f64], rate: u32) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let mut f = File::create(path)?;
    f.write_all(b"RIFF")?;
    f.write_all(&riff_size.to_le_bytes())?;
    f.write_all(b"WAVE")?;
    f.write_all(b"fmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&(rate * 2).to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        pcm.extend_from_slice(&v.to_le_bytes());
    }
    f.write_all(&pcm)?;
    Ok(())
}

/// Generate a realistic multi-stem worship folder for instant testing of import, BPM/key detection, and mixdown.
pub fn generate_demo_song_folder(
    base_dir: &Path,
    song_name: &str,
    bpm: f64,
    seconds: f64,
) -> Result<Vec<PathBuf>> {
    let rate = 24_000u32;
    let n = ((rate as f64) * seconds).round() as usize;
    let song_dir = base_dir.join(song_name);
    fs::create_dir_all(&song_dir)?;

    let beat_sec = 60.0 / bpm;
    let mut click = vec![0.0_f64; n];
    let mut t = 0.05;
    let mut beat_idx = 0usize;
    while t < seconds - 0.05 {
        let start = (t * rate as f64) as usize;
        let freq = if beat_idx.is_multiple_of(4) { 1600.0 } else { 1000.0 };
        let pulse_len = (0.015 * rate as f64) as usize;
        for k in 0..pulse_len {
            if start + k < n {
                let env = (-(k as f64) / (0.004 * rate as f64)).exp();
                click[start + k] = 0.65 * env * (2.0 * PI * freq * (k as f64) / (rate as f64)).sin();
            }
        }
        t += beat_sec;
        beat_idx += 1;
    }

    let rf = rate as f64;
    let kick_in: Vec<f64> = (0..n)
        .map(|i| {
            let s = i as f64 / rf;
            0.25 * (2.0 * PI * 65.0 * s).sin() * (0.5 + 0.5 * (2.0 * PI * (bpm / 60.0) * s).sin())
        })
        .collect();
    let kick_out: Vec<f64> = (0..n).map(|i| 0.20 * (2.0 * PI * 55.0 * i as f64 / rf).sin()).collect();
    let snare: Vec<f64> = (0..n)
        .map(|i| {
            if (i / (rate as usize / 2)) % 2 == 1 {
                0.18 * (2.0 * PI * 210.0 * i as f64 / rf).sin()
            } else {
                0.0
            }
        })
        .collect();

    let e_major = [164.81, 207.65, 246.94, 329.63];
    let bass: Vec<f64> = (0..n).map(|i| 0.35 * (2.0 * PI * 82.41 * i as f64 / rf).sin()).collect();
    let pad: Vec<f64> = (0..n)
        .map(|i| {
            let s = i as f64 / rf;
            0.18 * e_major.iter().map(|f| (2.0 * PI * f * s).sin()).sum::<f64>() / e_major.len() as f64
        })
        .collect();
    let ag_l: Vec<f64> = (0..n)
        .map(|i| if i >= rate as usize { 0.22 * (2.0 * PI * 329.63 * i as f64 / rf).sin() } else { 0.0 })
        .collect();
    let ag_r: Vec<f64> = (0..n)
        .map(|i| if i >= rate as usize { 0.22 * (2.0 * PI * 246.94 * i as f64 / rf).sin() } else { 0.0 })
        .collect();
    let lead_vox: Vec<f64> = (0..n)
        .map(|i| {
            if i >= (2 * rate as usize) && i <= (7 * rate as usize) {
                0.30 * (2.0 * PI * 415.30 * i as f64 / rf).sin()
            } else {
                0.0
            }
        })
        .collect();

    let specs: &[(&str, &[f64])] = &[
        ("01 Click.wav", &click),
        ("02 Kick In.wav", &kick_in),
        ("03 Kick Out.wav", &kick_out),
        ("04 Snare Top.wav", &snare),
        ("05 Bass.wav", &bass),
        ("06 Keys Pad.wav", &pad),
        ("07 Acoustic L.wav", &ag_l),
        ("08 Acoustic R.wav", &ag_r),
        ("09 Lead Vocal.wav", &lead_vox),
    ];

    let mut created = Vec::with_capacity(specs.len());
    for (fname, data) in specs {
        let p = song_dir.join(fname);
        write_mono_wav16(&p, data, rate)?;
        created.push(p);
    }
    Ok(created)
}
