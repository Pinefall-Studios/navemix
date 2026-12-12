//! Native cross-platform multi-source audio input engine (CoreAudio / WASAPI / ALSA via `cpal`)
//! plus browser/remote Web Audio telemetry ingest, real-time 1024-pt FFT spectral & feedback
//! analysis, shared-device channel multiplexing, and optional safe headphone/PA monitor output.

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceType, I24, InterfaceType, Sample, SampleFormat, Stream, StreamConfig, U24};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::{NaveMixError, Result};
use crate::models::{
    AudioInputMeterReading, AudioInputSpectrum, DiagnosticItem, round_n,
};
use crate::storage::{
    AudioInputRole, AudioInputSettings, AudioInputSettingsStore, AudioInputSourceConfig,
    AudioSourceKind, ChannelSelection,
};

const RING_CAP: usize = 2048;
const MONITOR_RING_CAP: usize = 8192; // stereo pairs
const FFT_SIZE: usize = 1024;
const CLIP_LATCH_MS: u64 = 1200;
const ACTIVE_WINDOW_MS: u64 = 1500;
const BROWSER_STALE_SECS: u64 = 3;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn db_to_linear(db: f64) -> f32 {
    if !db.is_finite() || db <= -80.0 {
        0.0
    } else {
        10_f64.powf(db.clamp(-80.0, 24.0) / 20.0) as f32
    }
}

pub fn linear_to_dbfs(linear: f64) -> f64 {
    if !linear.is_finite() || linear <= 1e-5 {
        -90.0
    } else {
        (20.0 * linear.log10()).clamp(-90.0, 0.0)
    }
}

/// Map dBFS (-60..0) smoothly onto the console meter 0..1 visual range.
pub fn dbfs_to_meter(dbfs: f64) -> f64 {
    if !dbfs.is_finite() || dbfs <= -60.0 {
        0.0
    } else {
        ((dbfs + 60.0) / 60.0).clamp(0.0, 1.0)
    }
}

fn channel_mode_to_u8(mode: ChannelSelection) -> u8 {
    match mode {
        ChannelSelection::All => 0,
        ChannelSelection::Mono => 1,
        ChannelSelection::Stereo => 2,
    }
}

fn u8_to_channel_mode(v: u8) -> ChannelSelection {
    match v {
        1 => ChannelSelection::Mono,
        2 => ChannelSelection::Stereo,
        _ => ChannelSelection::All,
    }
}

/// Extract a mono analysis sample from an interleaved audio frame according to channel selection.
pub fn demux_frame_mono(frame: &[f32], mode: ChannelSelection, ch_1based: u16) -> f32 {
    let n = frame.len();
    if n == 0 {
        return 0.0;
    }
    match mode {
        ChannelSelection::Mono => {
            let idx = (ch_1based.saturating_sub(1) as usize).min(n - 1);
            frame[idx]
        }
        ChannelSelection::Stereo => {
            let l_idx = (ch_1based.saturating_sub(1) as usize).min(n - 1);
            let r_idx = (l_idx + 1).min(n - 1);
            0.5 * (frame[l_idx] + frame[r_idx])
        }
        ChannelSelection::All => {
            if n == 1 {
                frame[0]
            } else {
                let sum: f32 = frame.iter().copied().sum();
                (sum / (n as f32).sqrt()).clamp(-1.0, 1.0)
            }
        }
    }
}

/// Extract a stereo (L, R) pair from an interleaved audio frame for live monitoring.
pub fn demux_frame_stereo(frame: &[f32], mode: ChannelSelection, ch_1based: u16) -> (f32, f32) {
    let n = frame.len();
    if n == 0 {
        return (0.0, 0.0);
    }
    match mode {
        ChannelSelection::Mono => {
            let idx = (ch_1based.saturating_sub(1) as usize).min(n - 1);
            let s = frame[idx];
            (s, s)
        }
        ChannelSelection::Stereo => {
            let l_idx = (ch_1based.saturating_sub(1) as usize).min(n - 1);
            let r_idx = (l_idx + 1).min(n - 1);
            (frame[l_idx], frame[r_idx])
        }
        ChannelSelection::All => {
            if n == 1 {
                (frame[0], frame[0])
            } else if n == 2 {
                (frame[0], frame[1])
            } else {
                let mut l = 0.0f32;
                let mut r = 0.0f32;
                let mut lc = 0usize;
                let mut rc = 0usize;
                for (i, &s) in frame.iter().enumerate() {
                    if i % 2 == 0 {
                        l += s;
                        lc += 1;
                    } else {
                        r += s;
                        rc += 1;
                    }
                }
                let ls = if lc > 0 { (l / (lc as f32).sqrt()).clamp(-1.0, 1.0) } else { 0.0 };
                let rs = if rc > 0 { (r / (rc as f32).sqrt()).clamp(-1.0, 1.0) } else { ls };
                (ls, rs)
            }
        }
    }
}

/// Pure-Rust in-place iterative radix-2 Cooley-Tukey FFT.
fn fft_radix2(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);

    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let ang = -2.0 * PI / (len as f64);
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();
        let mut i = 0usize;
        while i < n {
            let mut w_re = 1.0f64;
            let mut w_im = 0.0f64;
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + half] * w_re - im[i + k + half] * w_im;
                let v_im = re[i + k + half] * w_im + im[i + k + half] * w_re;
                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;
                let next_re = w_re * wlen_re - w_im * wlen_im;
                w_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// Analyze recent mono samples to compute a 5-band normalized spectrum and detect narrowband
/// feedback/ringing frequencies (returns `(spectrum, ringing_hz)`).
pub fn analyze_spectrum_and_ringing(
    samples: &[f32],
    sample_rate: u32,
) -> (AudioInputSpectrum, Option<f64>) {
    if samples.len() < 128 || sample_rate == 0 {
        return (AudioInputSpectrum::default(), None);
    }

    let take = samples.len().min(FFT_SIZE);
    let slice = &samples[samples.len() - take..];

    // Check overall signal floor first so quiet room noise never triggers false ringing
    let mut sum_sq = 0.0f64;
    for &s in slice {
        let v = s as f64;
        sum_sq += v * v;
    }
    let rms_db = linear_to_dbfs((sum_sq / take as f64).sqrt());
    if rms_db < -62.0 {
        return (AudioInputSpectrum::default(), None);
    }

    let mut re = [0.0f64; FFT_SIZE];
    let mut im = [0.0f64; FFT_SIZE];
    let denom = (take.saturating_sub(1)).max(1) as f64;
    for (i, &s) in slice.iter().enumerate() {
        // Hann window
        let win = 0.5 * (1.0 - (2.0 * PI * i as f64 / denom).cos());
        re[i] = (s as f64) * win;
    }

    fft_radix2(&mut re, &mut im);

    let half = FFT_SIZE / 2;
    let bin_hz = (sample_rate as f64) / (FFT_SIZE as f64);
    let scale = 2.0 / (take as f64 * 0.5); // compensate Hann coherent gain (~0.5)

    let mut mags_db = [0.0f64; FFT_SIZE / 2];
    let mut band_pow = [0.0f64; 5];
    let mut band_cnt = [0usize; 5];

    for k in 1..half {
        let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() * scale;
        let db = linear_to_dbfs(mag);
        mags_db[k] = db;
        let freq = k as f64 * bin_hz;
        let p = mag * mag;
        let bidx = if freq < 20.0 {
            continue;
        } else if freq < 80.0 {
            0
        } else if freq < 250.0 {
            1
        } else if freq < 800.0 {
            2
        } else if freq < 4000.0 {
            3
        } else if freq <= 16000.0 {
            4
        } else {
            continue;
        };
        band_pow[bidx] += p;
        band_cnt[bidx] += 1;
    }

    let band_norm = |idx: usize| -> f64 {
        if band_cnt[idx] == 0 {
            return 0.0;
        }
        // Total band RMS power mapped to dBFS -> 0..1
        let db = linear_to_dbfs(band_pow[idx].sqrt());
        round_n(dbfs_to_meter(db), 3)
    };

    let spectrum = AudioInputSpectrum {
        sub: band_norm(0),
        low: band_norm(1),
        low_mid: band_norm(2),
        high_mid: band_norm(3),
        high: band_norm(4),
    };

    // Narrowband feedback/ringing detector (120 Hz .. 12 kHz)
    let mut ringing_hz = None;
    if rms_db > -42.0 {
        let min_bin = ((120.0 / bin_hz).ceil() as usize).max(3);
        let max_bin = ((12000.0 / bin_hz).floor() as usize).min(half.saturating_sub(4));
        let mut best_prominence = 0.0f64;
        let mut best_bin = 0usize;

        for k in min_bin..=max_bin {
            let v = mags_db[k];
            if v < -34.0 {
                continue;
            }
            // Must be a local peak
            if v < mags_db[k - 1] || v < mags_db[k + 1] {
                continue;
            }
            // Compare against surrounding neighborhood (±4..±16 bins)
            let mut sum = 0.0f64;
            let mut cnt = 0usize;
            for off in 4..=16 {
                if k > off {
                    sum += mags_db[k - off];
                    cnt += 1;
                }
                if k + off < half {
                    sum += mags_db[k + off];
                    cnt += 1;
                }
            }
            if cnt == 0 {
                continue;
            }
            let local_floor = sum / cnt as f64;
            let prominence = v - local_floor;
            if prominence > best_prominence {
                best_prominence = prominence;
                best_bin = k;
            }
        }

        if best_prominence >= 15.0 && best_bin > 0 {
            ringing_hz = Some(round_n(best_bin as f64 * bin_hz, 0));
        }
    }

    (spectrum, ringing_hz)
}

// --- Device Discovery & Classification ---

fn interface_type_str(it: InterfaceType) -> &'static str {
    match it {
        InterfaceType::BuiltIn => "built_in",
        InterfaceType::Usb => "usb",
        InterfaceType::Bluetooth => "bluetooth",
        InterfaceType::Pci => "pci",
        InterfaceType::FireWire => "firewire",
        InterfaceType::Thunderbolt => "thunderbolt",
        InterfaceType::Hdmi => "hdmi",
        InterfaceType::Line => "line",
        InterfaceType::Spdif => "spdif",
        InterfaceType::Network => "network",
        InterfaceType::Virtual => "virtual",
        InterfaceType::DisplayPort => "displayport",
        InterfaceType::Aggregate => "aggregate",
        _ => "unknown",
    }
}

fn device_type_str(dt: DeviceType) -> &'static str {
    match dt {
        DeviceType::Speaker => "speaker",
        DeviceType::Microphone => "microphone",
        DeviceType::Headphones => "headphones",
        DeviceType::Headset => "headset",
        DeviceType::Earpiece => "earpiece",
        DeviceType::Handset => "handset",
        DeviceType::HearingAid => "hearing_aid",
        DeviceType::Dock => "dock",
        DeviceType::Tuner => "tuner",
        DeviceType::Virtual => "virtual",
        _ => "unknown",
    }
}

pub fn classify_device_category(
    name: &str,
    interface_type: &str,
    device_type: &str,
    channels: u16,
    is_default: bool,
) -> String {
    let low = name.to_ascii_lowercase();
    if low.contains("dante") || low.contains("ravenna") || low.contains("aes67") || low.contains("ndi") || interface_type == "network" {
        return "Network / Dante".into();
    }
    if low.contains("blackhole")
        || low.contains("loopback")
        || low.contains("soundflower")
        || low.contains("vb-cable")
        || low.contains("voicemeeter")
        || low.contains("teams audio")
        || low.contains("zoomaudio")
        || low.contains("obs")
        || low.contains("virtual")
        || interface_type == "virtual"
        || device_type == "virtual"
    {
        return "Virtual / Loopback".into();
    }
    if low.contains("aggregate") || interface_type == "aggregate" {
        return "Aggregate Device".into();
    }
    if low.contains("x32")
        || low.contains("m32")
        || low.contains("x-usb")
        || low.contains("x-live")
        || low.contains("wing")
        || low.contains("xr18")
        || low.contains("mr18")
        || low.contains("sq-")
        || low.contains("qu-")
        || low.contains("yamaha")
        || low.contains("tf1")
        || low.contains("tf3")
        || low.contains("tf5")
        || low.contains("dm3")
        || low.contains("ui24")
    {
        return "Digital Mixer USB".into();
    }
    if low.contains("iphone")
        || low.contains("ipad")
        || low.contains("airpods")
        || low.contains("bluetooth")
        || interface_type == "bluetooth"
    {
        return "Wireless / Continuity".into();
    }
    if interface_type == "line" || low.contains("line in") || low.contains("line-in") || low.contains("aux") {
        return "Line-In / Aux".into();
    }
    if interface_type == "built_in"
        || low.contains("built-in")
        || low.contains("macbook")
        || low.contains("imac")
        || low.contains("internal microphone")
    {
        return "Local Mic".into();
    }
    if interface_type == "usb"
        || interface_type == "thunderbolt"
        || interface_type == "firewire"
        || low.contains("scarlett")
        || low.contains("focusrite")
        || low.contains("presonus")
        || low.contains("apollo")
        || low.contains("motu")
        || low.contains("audient")
        || low.contains("behringer")
        || low.contains("umc")
        || low.contains("steinberg")
        || low.contains("rme")
        || low.contains("ssl")
        || low.contains("zoom")
    {
        if channels >= 2 && !low.contains("mic") && !low.contains("yeti") && !low.contains("mv7") {
            return "Audio Interface".into();
        }
        return "USB Mic / Interface".into();
    }
    if channels >= 4 {
        return "Multi-Channel Interface".into();
    }
    if is_default || device_type == "microphone" || low.contains("mic") {
        return "Local Mic".into();
    }
    "Audio Input".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub manufacturer: Option<String>,
    pub is_default: bool,
    pub is_input: bool,
    pub is_output: bool,
    pub channels: u16,
    pub sample_rate: u32,
    pub sample_format: String,
    pub interface_type: String,
    pub device_type: String,
    pub category: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudioHostInventory {
    pub host_name: String,
    pub inputs: Vec<AudioDeviceInfo>,
    pub outputs: Vec<AudioDeviceInfo>,
    pub default_input_id: Option<String>,
    pub default_input_name: Option<String>,
    pub default_output_id: Option<String>,
    pub default_output_name: Option<String>,
}

fn inspect_cpal_device(
    device: &cpal::Device,
    is_input: bool,
    default_id: Option<&str>,
    default_name: Option<&str>,
) -> Option<AudioDeviceInfo> {
    let desc = device.description().ok();
    let name = desc
        .as_ref()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|| device.to_string());
    if name.trim().is_empty() {
        return None;
    }
    let id = device
        .id()
        .map(|d| d.to_string())
        .unwrap_or_else(|_| name.clone());

    let (channels, sample_rate, sample_format) = if is_input {
        if let Ok(cfg) = device.default_input_config() {
            (cfg.channels(), cfg.sample_rate(), format!("{:?}", cfg.sample_format()))
        } else if let Ok(configs) = device.supported_input_configs() {
            let c = configs.max_by_key(|c| (c.channels(), c.max_sample_rate()))?;
            (
                c.channels(),
                c.max_sample_rate().min(48_000).max(c.min_sample_rate()),
                format!("{:?}", c.sample_format()),
            )
        } else {
            return None;
        }
    } else if let Ok(cfg) = device.default_output_config() {
        (cfg.channels(), cfg.sample_rate(), format!("{:?}", cfg.sample_format()))
    } else if let Ok(configs) = device.supported_output_configs() {
        let c = configs.max_by_key(|c| (c.channels(), c.max_sample_rate()))?;
        (
            c.channels(),
            c.max_sample_rate().min(48_000).max(c.min_sample_rate()),
            format!("{:?}", c.sample_format()),
        )
    } else {
        return None;
    };

    if channels == 0 {
        return None;
    }

    let manufacturer = desc.as_ref().and_then(|d| d.manufacturer().map(str::to_string));
    let iface = desc
        .as_ref()
        .map(|d| interface_type_str(d.interface_type()))
        .unwrap_or("unknown");
    let dtype = desc
        .as_ref()
        .map(|d| device_type_str(d.device_type()))
        .unwrap_or("unknown");

    let is_default = default_id.is_some_and(|did| did == id)
        || default_name.is_some_and(|dn| dn.eq_ignore_ascii_case(&name));

    let category = if is_input {
        classify_device_category(&name, iface, dtype, channels, is_default)
    } else {
        let low = name.to_ascii_lowercase();
        if iface == "built_in" || low.contains("macbook") || low.contains("built-in") || low.contains("speakers") {
            "Built-in Output".into()
        } else if low.contains("headphone") {
            "Headphones".into()
        } else if iface == "bluetooth" || low.contains("airpods") || low.contains("bluetooth") {
            "Wireless Output".into()
        } else if iface == "virtual" || low.contains("teams") || low.contains("blackhole") || low.contains("loopback") {
            "Virtual Output".into()
        } else if iface == "usb" || iface == "thunderbolt" || low.contains("scarlett") || low.contains("usb") {
            "Audio Interface Out".into()
        } else {
            "Audio Output".into()
        }
    };

    Some(AudioDeviceInfo {
        id,
        name,
        manufacturer,
        is_default,
        is_input,
        is_output: !is_input,
        channels,
        sample_rate,
        sample_format,
        interface_type: iface.into(),
        device_type: dtype.into(),
        category,
    })
}

pub fn enumerate_audio_devices() -> AudioHostInventory {
    let host = cpal::default_host();
    let host_name = format!("{:?}", host.id());

    let def_in = host.default_input_device();
    let def_in_id = def_in.as_ref().and_then(|d| d.id().ok().map(|i| i.to_string()));
    let def_in_name = def_in.as_ref().map(|d| {
        d.description()
            .map(|x| x.name().to_string())
            .unwrap_or_else(|_| d.to_string())
    });

    let def_out = host.default_output_device();
    let def_out_id = def_out.as_ref().and_then(|d| d.id().ok().map(|i| i.to_string()));
    let def_out_name = def_out.as_ref().map(|d| {
        d.description()
            .map(|x| x.name().to_string())
            .unwrap_or_else(|_| d.to_string())
    });

    let mut inputs = Vec::new();
    if let Ok(devs) = host.input_devices() {
        for dev in devs {
            if let Some(info) =
                inspect_cpal_device(&dev, true, def_in_id.as_deref(), def_in_name.as_deref())
            {
                inputs.push(info);
            }
        }
    }
    // Sort default first, then alphabetically
    inputs.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    let mut outputs = Vec::new();
    if let Ok(devs) = host.output_devices() {
        for dev in devs {
            if let Some(info) =
                inspect_cpal_device(&dev, false, def_out_id.as_deref(), def_out_name.as_deref())
            {
                outputs.push(info);
            }
        }
    }
    outputs.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    AudioHostInventory {
        host_name,
        inputs,
        outputs,
        default_input_id: def_in_id,
        default_input_name: def_in_name,
        default_output_id: def_out_id,
        default_output_name: def_out_name,
    }
}

// --- Real-time Ring Buffers & Lock-Free Source Runtime ---

struct MonoRing {
    buf: Vec<f32>,
    write_pos: usize,
    filled: usize,
}

impl MonoRing {
    fn new(cap: usize) -> Self {
        Self {
            buf: vec![0.0; cap],
            write_pos: 0,
            filled: 0,
        }
    }

    fn push(&mut self, sample: f32) {
        self.buf[self.write_pos] = sample;
        self.write_pos = (self.write_pos + 1) % self.buf.len();
        if self.filled < self.buf.len() {
            self.filled += 1;
        }
    }

    fn copy_latest(&self, out: &mut Vec<f32>, max_samples: usize) {
        out.clear();
        let take = self.filled.min(max_samples);
        if take == 0 {
            return;
        }
        let cap = self.buf.len();
        let start = (self.write_pos + cap - take) % cap;
        if start + take <= cap {
            out.extend_from_slice(&self.buf[start..start + take]);
        } else {
            let first = cap - start;
            out.extend_from_slice(&self.buf[start..]);
            out.extend_from_slice(&self.buf[..take - first]);
        }
    }
}

struct StereoQueue {
    buf: Vec<(f32, f32)>,
    head: usize,
    tail: usize,
    len: usize,
}

impl StereoQueue {
    fn new(cap: usize) -> Self {
        Self {
            buf: vec![(0.0, 0.0); cap],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    fn push(&mut self, frame: (f32, f32)) {
        let cap = self.buf.len();
        if self.len == cap {
            // Overwrite oldest sample to stay low-latency
            self.head = (self.head + 1) % cap;
            self.len -= 1;
        }
        self.buf[self.tail] = frame;
        self.tail = (self.tail + 1) % cap;
        self.len += 1;
    }

    fn pop(&mut self) -> Option<(f32, f32)> {
        if self.len == 0 {
            return None;
        }
        let v = self.buf[self.head];
        self.head = (self.head + 1) % self.buf.len();
        self.len -= 1;
        Some(v)
    }

    fn clear(&mut self) {
        self.head = 0;
        self.tail = 0;
        self.len = 0;
    }
}

pub struct SourceRuntime {
    pub id: String,
    pub gain_lin_bits: AtomicU32,
    pub muted: AtomicBool,
    pub enabled: AtomicBool,
    pub channel_mode: AtomicU8,
    pub channel_1based: AtomicU16,
    pub peak_bits: AtomicU32,
    pub rms_bits: AtomicU32,
    pub clip_until_ms: AtomicU64,
    pub last_audio_ms: AtomicU64,
    pub sample_rate: AtomicU32,
    pub device_channels: AtomicU16,
    mono_ring: Mutex<MonoRing>,
    monitor_queue: Mutex<StereoQueue>,
    pub last_error: RwLock<Option<String>>,
    pub browser_telemetry: RwLock<Option<(Instant, AudioInputMeterReading)>>,
}

impl SourceRuntime {
    fn from_config(cfg: &AudioInputSourceConfig) -> Self {
        Self {
            id: cfg.id.clone(),
            gain_lin_bits: AtomicU32::new(db_to_linear(cfg.gain_db).to_bits()),
            muted: AtomicBool::new(cfg.muted),
            enabled: AtomicBool::new(cfg.enabled),
            channel_mode: AtomicU8::new(channel_mode_to_u8(cfg.channel_mode)),
            channel_1based: AtomicU16::new(cfg.channel.max(1)),
            peak_bits: AtomicU32::new(0.0f32.to_bits()),
            rms_bits: AtomicU32::new(0.0f32.to_bits()),
            clip_until_ms: AtomicU64::new(0),
            last_audio_ms: AtomicU64::new(0),
            sample_rate: AtomicU32::new(48_000),
            device_channels: AtomicU16::new(1),
            mono_ring: Mutex::new(MonoRing::new(RING_CAP)),
            monitor_queue: Mutex::new(StereoQueue::new(MONITOR_RING_CAP)),
            last_error: RwLock::new(None),
            browser_telemetry: RwLock::new(None),
        }
    }

    fn sync_params(&self, cfg: &AudioInputSourceConfig) {
        self.gain_lin_bits
            .store(db_to_linear(cfg.gain_db).to_bits(), Ordering::Relaxed);
        self.muted.store(cfg.muted, Ordering::Relaxed);
        self.enabled.store(cfg.enabled, Ordering::Relaxed);
        self.channel_mode
            .store(channel_mode_to_u8(cfg.channel_mode), Ordering::Relaxed);
        self.channel_1based
            .store(cfg.channel.max(1), Ordering::Relaxed);
    }

    fn set_error(&self, err: Option<String>) {
        *self.last_error.write().unwrap_or_else(|e| e.into_inner()) = err;
    }

    /// Process a block of interleaved f32 frames in the real-time audio callback (lock-free atomics + try_lock).
    fn ingest_interleaved(&self, frames_f32: &[f32], dev_channels: usize, monitor_active: bool) {
        if dev_channels == 0 || !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let now_ms = now_epoch_ms();
        self.last_audio_ms.store(now_ms, Ordering::Relaxed);

        if self.muted.load(Ordering::Relaxed) {
            self.peak_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
            self.rms_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
            return;
        }

        let gain = f32::from_bits(self.gain_lin_bits.load(Ordering::Relaxed));
        let mode = u8_to_channel_mode(self.channel_mode.load(Ordering::Relaxed));
        let ch = self.channel_1based.load(Ordering::Relaxed);

        let mut block_peak = 0.0f32;
        let mut sum_sq = 0.0f64;
        let mut count = 0usize;

        let mut ring_guard = self.mono_ring.try_lock().ok();
        let mut mon_guard = if monitor_active {
            self.monitor_queue.try_lock().ok()
        } else {
            None
        };

        for frame in frames_f32.chunks_exact(dev_channels) {
            let m = demux_frame_mono(frame, mode, ch) * gain;
            let abs_m = m.abs();
            if abs_m > block_peak {
                block_peak = abs_m;
            }
            sum_sq += (m as f64) * (m as f64);
            count += 1;

            if let Some(ref mut r) = ring_guard {
                r.push(m.clamp(-1.0, 1.0));
            }
            if let Some(ref mut mq) = mon_guard {
                let (l, r) = demux_frame_stereo(frame, mode, ch);
                mq.push(((l * gain).clamp(-1.5, 1.5), (r * gain).clamp(-1.5, 1.5)));
            }
        }

        if count == 0 {
            return;
        }

        let block_rms = (sum_sq / count as f64).sqrt() as f32;
        if block_peak >= 0.985 {
            self.clip_until_ms
                .store(now_ms + CLIP_LATCH_MS, Ordering::Relaxed);
        }

        // Smooth peak hold (fast attack, smooth release) & RMS
        let prev_peak = f32::from_bits(self.peak_bits.load(Ordering::Relaxed));
        let next_peak = if block_peak >= prev_peak {
            block_peak
        } else {
            prev_peak * 0.88 + block_peak * 0.12
        };
        self.peak_bits
            .store(next_peak.min(1.5).to_bits(), Ordering::Relaxed);

        let prev_rms = f32::from_bits(self.rms_bits.load(Ordering::Relaxed));
        let next_rms = prev_rms * 0.65 + block_rms * 0.35;
        self.rms_bits
            .store(next_rms.min(1.5).to_bits(), Ordering::Relaxed);
    }

    fn read_meter(&self, kind: AudioSourceKind) -> AudioInputMeterReading {
        let err = self.last_error.read().unwrap_or_else(|e| e.into_inner()).clone();
        if !self.enabled.load(Ordering::Relaxed) {
            return AudioInputMeterReading {
                source_id: self.id.clone(),
                active: false,
                peak: 0.0,
                average: 0.0,
                peak_dbfs: -90.0,
                rms_dbfs: -90.0,
                clipping: false,
                spectrum: AudioInputSpectrum::default(),
                ringing_hz: None,
                error: err,
            };
        }

        if kind == AudioSourceKind::BrowserInput {
            let guard = self.browser_telemetry.read().unwrap_or_else(|e| e.into_inner());
            if let Some((ts, ref reading)) = *guard
                && ts.elapsed() <= Duration::from_secs(BROWSER_STALE_SECS)
            {
                let mut out = reading.clone();
                if self.muted.load(Ordering::Relaxed) {
                    out.peak = 0.0;
                    out.average = 0.0;
                    out.peak_dbfs = -90.0;
                    out.rms_dbfs = -90.0;
                    out.clipping = false;
                    out.spectrum = AudioInputSpectrum::default();
                    out.ringing_hz = None;
                }
                out.error = err;
                return out;
            }
            return AudioInputMeterReading {
                source_id: self.id.clone(),
                active: false,
                peak: 0.0,
                average: 0.0,
                peak_dbfs: -90.0,
                rms_dbfs: -90.0,
                clipping: false,
                spectrum: AudioInputSpectrum::default(),
                ringing_hz: None,
                error: err,
            };
        }

        let now_ms = now_epoch_ms();
        let last_ms = self.last_audio_ms.load(Ordering::Relaxed);
        let active = last_ms > 0 && now_ms.saturating_sub(last_ms) <= ACTIVE_WINDOW_MS;
        if !active || self.muted.load(Ordering::Relaxed) {
            return AudioInputMeterReading {
                source_id: self.id.clone(),
                active,
                peak: 0.0,
                average: 0.0,
                peak_dbfs: -90.0,
                rms_dbfs: -90.0,
                clipping: false,
                spectrum: AudioInputSpectrum::default(),
                ringing_hz: None,
                error: err,
            };
        }

        let peak_lin = f32::from_bits(self.peak_bits.load(Ordering::Relaxed)) as f64;
        let rms_lin = f32::from_bits(self.rms_bits.load(Ordering::Relaxed)) as f64;
        // Decay slightly when read between sparse callbacks
        let decayed = (peak_lin as f32) * 0.92;
        self.peak_bits.store(decayed.to_bits(), Ordering::Relaxed);

        let peak_dbfs = round_n(linear_to_dbfs(peak_lin), 1);
        let rms_dbfs = round_n(linear_to_dbfs(rms_lin), 1);
        let clipping = now_ms <= self.clip_until_ms.load(Ordering::Relaxed) || peak_lin >= 0.985;

        let mut samples = Vec::with_capacity(FFT_SIZE);
        if let Ok(ring) = self.mono_ring.lock() {
            ring.copy_latest(&mut samples, FFT_SIZE);
        }
        let sr = self.sample_rate.load(Ordering::Relaxed);
        let (spectrum, ringing_hz) = analyze_spectrum_and_ringing(&samples, sr);

        AudioInputMeterReading {
            source_id: self.id.clone(),
            active,
            peak: round_n(dbfs_to_meter(peak_dbfs), 3),
            average: round_n(dbfs_to_meter(rms_dbfs), 3),
            peak_dbfs,
            rms_dbfs,
            clipping,
            spectrum,
            ringing_hz,
            error: err,
        }
    }
}

// --- Dedicated Audio I/O Thread (Cross-platform safe even when cpal::Stream is !Send) ---

enum EngineCmd {
    Reconcile {
        sources: Vec<(AudioInputSourceConfig, Arc<SourceRuntime>)>,
        monitor_enabled: bool,
        monitor_output_device: Option<String>,
        monitor_volume_db: f64,
        reply: mpsc::Sender<AudioHostInventory>,
    },
    Rescan {
        reply: mpsc::Sender<AudioHostInventory>,
    },
    Shutdown,
}

fn friendly_stream_error(err: &cpal::Error, device_name: &str) -> String {
    let raw = err.to_string();
    let low = raw.to_ascii_lowercase();
    if low.contains("permission") || low.contains("denied") || low.contains("authorized") {
        format!(
            "Microphone permission denied for \"{device_name}\". Grant access in System Settings -> Privacy & Security -> Microphone (or click Add Browser Mic)."
        )
    } else if low.contains("busy") || low.contains("in use") {
        format!("\"{device_name}\" is busy in another app. Close exclusive audio apps or pick another input.")
    } else if low.contains("not available") || low.contains("disconnected") {
        format!("\"{device_name}\" was disconnected. Reconnect it and click Rescan Devices.")
    } else {
        format!("Audio stream error on \"{device_name}\": {raw}")
    }
}

fn resolve_input_device(
    host: &cpal::Host,
    device_id: Option<&str>,
    device_name: &str,
) -> Option<cpal::Device> {
    if device_id == Some("default") || device_name.eq_ignore_ascii_case("default") {
        return host.default_input_device();
    }
    let devs: Vec<cpal::Device> = host.input_devices().ok()?.collect();
    if let Some(target_id) = device_id
        && !target_id.is_empty()
        && let Some(found) = devs
            .iter()
            .find(|d| d.id().ok().is_some_and(|id| id.to_string() == target_id))
    {
        return Some(found.clone());
    }
    if let Some(found) = devs.iter().find(|d| {
        let nm = d
            .description()
            .map(|x| x.name().to_string())
            .unwrap_or_else(|_| d.to_string());
        nm.eq_ignore_ascii_case(device_name)
    }) {
        return Some(found.clone());
    }
    if let Some(found) = devs.iter().find(|d| {
        let nm = d
            .description()
            .map(|x| x.name().to_string())
            .unwrap_or_else(|_| d.to_string());
        nm.to_ascii_lowercase().contains(&device_name.to_ascii_lowercase())
    }) {
        return Some(found.clone());
    }
    None
}

fn resolve_output_device(host: &cpal::Host, target: Option<&str>) -> Option<cpal::Device> {
    let Some(t) = target.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default")) else {
        return host.default_output_device();
    };
    let devs: Vec<cpal::Device> = host.output_devices().ok()?.collect();
    devs.into_iter().find(|d| {
        let id_match = d.id().ok().is_some_and(|id| id.to_string() == t);
        let nm = d
            .description()
            .map(|x| x.name().to_string())
            .unwrap_or_else(|_| d.to_string());
        id_match || nm.eq_ignore_ascii_case(t)
    })
}

fn build_typed_input_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    dev_channels: usize,
    targets: Vec<Arc<SourceRuntime>>,
    monitor_flag: Arc<AtomicBool>,
    device_label: String,
) -> std::result::Result<Stream, cpal::Error>
where
    T: cpal::SizedSample + Sample,
    f32: cpal::FromSample<T>,
{
    let err_targets = targets.clone();
    let mut scratch: Vec<f32> = Vec::with_capacity(2048);

    device.build_input_stream(
        config,
        move |data: &[T], _| {
            scratch.clear();
            scratch.reserve(data.len());
            for &s in data {
                scratch.push(s.to_sample::<f32>());
            }
            let mon = monitor_flag.load(Ordering::Relaxed);
            for rt in &targets {
                rt.ingest_interleaved(&scratch, dev_channels, mon);
            }
        },
        move |err| {
            let msg = friendly_stream_error(&err, &device_label);
            for rt in &err_targets {
                rt.set_error(Some(msg.clone()));
            }
        },
        Some(Duration::from_secs(2)),
    )
}

fn open_multiplexed_input_stream(
    device: &cpal::Device,
    targets: Vec<Arc<SourceRuntime>>,
    monitor_flag: Arc<AtomicBool>,
) -> std::result::Result<Stream, String> {
    let dev_name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| device.to_string());

    let supported = device
        .default_input_config()
        .or_else(|_| {
            device
                .supported_input_configs()
                .and_then(|mut it| {
                    it.next()
                        .map(|r| r.with_max_sample_rate())
                        .ok_or_else(|| cpal::Error::with_message(cpal::ErrorKind::UnsupportedConfig, "No supported input stream configs"))
                })
        })
        .map_err(|e| friendly_stream_error(&e, &dev_name))?;

    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let dev_channels = config.channels.max(1) as usize;
    let sr = config.sample_rate;

    for rt in &targets {
        rt.sample_rate.store(sr, Ordering::Relaxed);
        rt.device_channels.store(config.channels, Ordering::Relaxed);
        rt.set_error(None);
    }

    let stream_res = match sample_format {
        SampleFormat::F32 => build_typed_input_stream::<f32>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::F64 => build_typed_input_stream::<f64>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::I8 => build_typed_input_stream::<i8>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::I16 => build_typed_input_stream::<i16>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::I24 => build_typed_input_stream::<I24>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::I32 => build_typed_input_stream::<i32>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::I64 => build_typed_input_stream::<i64>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::U8 => build_typed_input_stream::<u8>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::U16 => build_typed_input_stream::<u16>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::U24 => build_typed_input_stream::<U24>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::U32 => build_typed_input_stream::<u32>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        SampleFormat::U64 => build_typed_input_stream::<u64>(device, config, dev_channels, targets, monitor_flag, dev_name.clone()),
        other => {
            return Err(format!(
                "Unsupported sample format {other:?} on \"{dev_name}\"."
            ));
        }
    };

    let stream = stream_res.map_err(|e| friendly_stream_error(&e, &dev_name))?;
    stream
        .play()
        .map_err(|e| friendly_stream_error(&e, &dev_name))?;
    Ok(stream)
}

fn build_typed_monitor_output<T>(
    device: &cpal::Device,
    config: StreamConfig,
    out_channels: usize,
    sources: Vec<Arc<SourceRuntime>>,
    monitor_gain: Arc<AtomicU32>,
) -> std::result::Result<Stream, cpal::Error>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            let gain = f32::from_bits(monitor_gain.load(Ordering::Relaxed));
            for frame in data.chunks_exact_mut(out_channels) {
                let mut sum_l = 0.0f32;
                let mut sum_r = 0.0f32;
                for rt in &sources {
                    if !rt.enabled.load(Ordering::Relaxed) || rt.muted.load(Ordering::Relaxed) {
                        continue;
                    }
                    if let Ok(mut q) = rt.monitor_queue.try_lock()
                        && let Some((l, r)) = q.pop()
                    {
                        sum_l += l;
                        sum_r += r;
                    }
                }
                // Soft safety limiter at -0.5 dBFS to protect ears & speakers
                let out_l = 0.94 * ((sum_l * gain) / 0.94).tanh();
                let out_r = 0.94 * ((sum_r * gain) / 0.94).tanh();
                if out_channels == 1 {
                    frame[0] = T::from_sample(0.5 * (out_l + out_r));
                } else {
                    frame[0] = T::from_sample(out_l);
                    frame[1] = T::from_sample(out_r);
                    for s in &mut frame[2..] {
                        *s = T::from_sample(0.0f32);
                    }
                }
            }
        },
        |_err| {},
        Some(Duration::from_secs(2)),
    )
}

fn open_monitor_output_stream(
    host: &cpal::Host,
    output_device: Option<&str>,
    sources: Vec<Arc<SourceRuntime>>,
    monitor_gain: Arc<AtomicU32>,
) -> Option<Stream> {
    let device = resolve_output_device(host, output_device)?;
    let supported = device.default_output_config().ok()?;
    let fmt = supported.sample_format();
    let config: StreamConfig = supported.into();
    let chs = config.channels.max(1) as usize;

    for rt in &sources {
        if let Ok(mut q) = rt.monitor_queue.lock() {
            q.clear();
        }
    }

    let stream = match fmt {
        SampleFormat::F32 => build_typed_monitor_output::<f32>(&device, config, chs, sources, monitor_gain).ok()?,
        SampleFormat::I16 => build_typed_monitor_output::<i16>(&device, config, chs, sources, monitor_gain).ok()?,
        SampleFormat::I32 => build_typed_monitor_output::<i32>(&device, config, chs, sources, monitor_gain).ok()?,
        SampleFormat::U16 => build_typed_monitor_output::<u16>(&device, config, chs, sources, monitor_gain).ok()?,
        _ => return None,
    };
    stream.play().ok()?;
    Some(stream)
}

fn spawn_audio_io_thread(
    monitor_flag: Arc<AtomicBool>,
    monitor_gain: Arc<AtomicU32>,
) -> mpsc::Sender<EngineCmd> {
    let (tx, rx) = mpsc::channel::<EngineCmd>();
    let _ = thread::Builder::new()
        .name("navemix-audio-io".into())
        .spawn(move || {
            let mut active_input_streams: Vec<Stream> = Vec::new();
            let mut active_monitor_stream: Option<Stream> = None;

            while let Ok(cmd) = rx.recv() {
                match cmd {
                    EngineCmd::Shutdown => {
                        active_input_streams.clear();
                        drop(active_monitor_stream.take());
                        break;
                    }
                    EngineCmd::Rescan { reply } => {
                        let inv = enumerate_audio_devices();
                        let _ = reply.send(inv);
                    }
                    EngineCmd::Reconcile {
                        sources,
                        monitor_enabled,
                        monitor_output_device,
                        monitor_volume_db,
                        reply,
                    } => {
                        // Drop existing streams cleanly before rebuilding
                        drop(active_monitor_stream.take());
                        active_input_streams.clear();

                        monitor_flag.store(monitor_enabled, Ordering::Relaxed);
                        monitor_gain.store(db_to_linear(monitor_volume_db).to_bits(), Ordering::Relaxed);

                        let host = cpal::default_host();
                        let inv = enumerate_audio_devices();

                        // Group enabled SystemDevice sources by unique physical OS device so
                        // multi-channel interfaces open ONE shared stream and demux to N sources!
                        let mut grouped: BTreeMap<String, (cpal::Device, Vec<Arc<SourceRuntime>>)> =
                            BTreeMap::new();
                        let mut all_system_rts: Vec<Arc<SourceRuntime>> = Vec::new();

                        for (cfg, rt) in sources {
                            rt.sync_params(&cfg);
                            if !cfg.enabled {
                                rt.set_error(None);
                                continue;
                            }
                            if cfg.kind != AudioSourceKind::SystemDevice {
                                rt.set_error(None);
                                continue;
                            }

                            match resolve_input_device(
                                &host,
                                cfg.device_id.as_deref(),
                                &cfg.device_name,
                            ) {
                                Some(dev) => {
                                    let key = dev
                                        .id()
                                        .map(|i| i.to_string())
                                        .unwrap_or_else(|_| dev.to_string());
                                    all_system_rts.push(Arc::clone(&rt));
                                    grouped
                                        .entry(key)
                                        .or_insert_with(|| (dev, Vec::new()))
                                        .1
                                        .push(rt);
                                }
                                None => {
                                    rt.set_error(Some(format!(
                                        "Audio device \"{}\" not found. Plug it in and click Rescan Devices.",
                                        cfg.device_name
                                    )));
                                }
                            }
                        }

                        for (_key, (dev, rts)) in grouped {
                            match open_multiplexed_input_stream(
                                &dev,
                                rts.clone(),
                                Arc::clone(&monitor_flag),
                            ) {
                                Ok(stream) => active_input_streams.push(stream),
                                Err(err_msg) => {
                                    for rt in rts {
                                        rt.set_error(Some(err_msg.clone()));
                                    }
                                }
                            }
                        }

                        if monitor_enabled && !all_system_rts.is_empty() {
                            active_monitor_stream = open_monitor_output_stream(
                                &host,
                                monitor_output_device.as_deref(),
                                all_system_rts,
                                Arc::clone(&monitor_gain),
                            );
                        }

                        let _ = reply.send(inv);
                    }
                }
            }
        });
    tx
}

// --- API Request / Telemetry Types ---

#[derive(Debug, Clone, Deserialize)]
pub struct AddAudioSourceRequest {
    pub label: Option<String>,
    #[serde(default)]
    pub kind: AudioSourceKind,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub channel_mode: ChannelSelection,
    #[serde(default = "default_ch_one")]
    pub channel: u16,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default = "default_true_flag")]
    pub enabled: bool,
    #[serde(default)]
    pub role: AudioInputRole,
    #[serde(default)]
    pub route_to_track: Option<String>,
}

fn default_ch_one() -> u16 {
    1
}
fn default_true_flag() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateAudioSourceRequest {
    pub label: Option<String>,
    pub device_id: Option<Option<String>>,
    pub device_name: Option<String>,
    pub channel_mode: Option<ChannelSelection>,
    pub channel: Option<u16>,
    pub gain_db: Option<f64>,
    pub enabled: Option<bool>,
    pub muted: Option<bool>,
    pub role: Option<AudioInputRole>,
    pub route_to_track: Option<Option<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BrowserAudioFrame {
    pub source_id: String,
    pub peak: f64,
    pub average: f64,
    #[serde(default)]
    pub peak_dbfs: Option<f64>,
    #[serde(default)]
    pub rms_dbfs: Option<f64>,
    #[serde(default)]
    pub clipping: bool,
    #[serde(default)]
    pub spectrum: AudioInputSpectrum,
    #[serde(default)]
    pub ringing_hz: Option<f64>,
}

// --- AudioInputManager ---

pub struct AudioInputManager {
    store: Arc<AudioInputSettingsStore>,
    runtimes: RwLock<HashMap<String, Arc<SourceRuntime>>>,
    inventory: RwLock<AudioHostInventory>,
    monitor_flag: Arc<AtomicBool>,
    monitor_gain: Arc<AtomicU32>,
    cmd_tx: Mutex<Option<mpsc::Sender<EngineCmd>>>,
}

impl AudioInputManager {
    pub fn new(store: Arc<AudioInputSettingsStore>) -> Arc<Self> {
        let saved = store.get();
        let mut rts = HashMap::new();
        for src in &saved.sources {
            rts.insert(src.id.clone(), Arc::new(SourceRuntime::from_config(src)));
        }
        let inv = enumerate_audio_devices();
        let monitor_flag = Arc::new(AtomicBool::new(saved.monitor_enabled));
        let monitor_gain = Arc::new(AtomicU32::new(db_to_linear(saved.monitor_volume_db).to_bits()));

        Arc::new(Self {
            store,
            runtimes: RwLock::new(rts),
            inventory: RwLock::new(inv),
            monitor_flag,
            monitor_gain,
            cmd_tx: Mutex::new(None),
        })
    }

    fn ensure_worker(&self) -> mpsc::Sender<EngineCmd> {
        let mut guard = self.cmd_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref tx) = *guard {
            return tx.clone();
        }
        let tx = spawn_audio_io_thread(
            Arc::clone(&self.monitor_flag),
            Arc::clone(&self.monitor_gain),
        );
        *guard = Some(tx.clone());
        tx
    }

    /// Reconnect all enabled saved sources on server startup.
    pub fn apply_saved_sources(&self) {
        let settings = self.store.get();
        let has_system_enabled = settings
            .sources
            .iter()
            .any(|s| s.enabled && s.kind == AudioSourceKind::SystemDevice);
        if has_system_enabled || settings.monitor_enabled {
            self.reconcile_streams();
        }
    }

    pub fn reconcile_streams(&self) {
        let settings = self.store.get();
        let mut pairs = Vec::with_capacity(settings.sources.len());
        {
            let mut rt_map = self.runtimes.write().unwrap_or_else(|e| e.into_inner());
            let valid_ids: std::collections::HashSet<&str> =
                settings.sources.iter().map(|s| s.id.as_str()).collect();
            rt_map.retain(|k, _| valid_ids.contains(k.as_str()));

            for src in &settings.sources {
                let rt = rt_map
                    .entry(src.id.clone())
                    .or_insert_with(|| Arc::new(SourceRuntime::from_config(src)));
                rt.sync_params(src);
                pairs.push((src.clone(), Arc::clone(rt)));
            }
        }

        let tx = self.ensure_worker();
        let (reply_tx, reply_rx) = mpsc::channel();
        if tx
            .send(EngineCmd::Reconcile {
                sources: pairs,
                monitor_enabled: settings.monitor_enabled,
                monitor_output_device: settings.monitor_output_device,
                monitor_volume_db: settings.monitor_volume_db,
                reply: reply_tx,
            })
            .is_ok()
            && let Ok(inv) = reply_rx.recv_timeout(Duration::from_secs(5))
        {
            *self.inventory.write().unwrap_or_else(|e| e.into_inner()) = inv;
        }
    }

    pub fn rescan_devices(&self) -> AudioHostInventory {
        let inv = if self.cmd_tx.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
            let tx = self.ensure_worker();
            let (reply_tx, reply_rx) = mpsc::channel();
            if tx.send(EngineCmd::Rescan { reply: reply_tx }).is_ok() {
                reply_rx
                    .recv_timeout(Duration::from_secs(4))
                    .unwrap_or_else(|_| enumerate_audio_devices())
            } else {
                enumerate_audio_devices()
            }
        } else {
            enumerate_audio_devices()
        };
        *self.inventory.write().unwrap_or_else(|e| e.into_inner()) = inv.clone();
        // Also retry any previously-errored system sources now that new devices may be plugged in
        let has_sys = self
            .store
            .get()
            .sources
            .iter()
            .any(|s| s.enabled && s.kind == AudioSourceKind::SystemDevice);
        if has_sys {
            self.reconcile_streams();
        }
        self.inventory.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn inventory(&self) -> AudioHostInventory {
        self.inventory.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn settings(&self) -> AudioInputSettings {
        self.store.get()
    }

    pub fn add_source(&self, req: AddAudioSourceRequest) -> Result<AudioInputSourceConfig> {
        let inv = self.inventory();
        let mut device_id = req.device_id.clone();
        let mut device_name = req.device_name.trim().to_string();

        if req.kind == AudioSourceKind::SystemDevice {
            if device_name.is_empty() && device_id.as_deref().unwrap_or("").is_empty() {
                // Default to local system microphone
                device_id = inv.default_input_id.clone().or_else(|| Some("default".into()));
                device_name = inv
                    .default_input_name
                    .clone()
                    .unwrap_or_else(|| "Default Microphone".into());
            } else if device_name.is_empty()
                && let Some(ref did) = device_id
            {
                device_name = inv
                    .inputs
                    .iter()
                    .find(|d| d.id == *did)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| did.clone());
            } else if device_id.is_none() {
                device_id = inv
                    .inputs
                    .iter()
                    .find(|d| d.name.eq_ignore_ascii_case(&device_name))
                    .map(|d| d.id.clone());
            }
        } else if device_name.is_empty() {
            device_name = "Browser Microphone".into();
        }

        let channel = req.channel.max(1);
        let default_label = match req.channel_mode {
            ChannelSelection::Mono => format!("{device_name} (Ch {channel})"),
            ChannelSelection::Stereo => format!("{device_name} (Ch {}/{})", channel, channel + 1),
            ChannelSelection::All => device_name.clone(),
        };
        let label = req
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_label);

        let src = AudioInputSourceConfig {
            id: format!("in_{}", &Uuid::new_v4().simple().to_string()[..8]),
            label,
            kind: req.kind,
            device_id,
            device_name,
            channel_mode: req.channel_mode,
            channel,
            gain_db: req.gain_db.clamp(-24.0, 24.0),
            enabled: req.enabled,
            muted: false,
            role: req.role,
            route_to_track: req
                .route_to_track
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        };

        let mut settings = self.store.get();
        settings.sources.push(src.clone());
        self.store.save(settings);

        {
            let mut rts = self.runtimes.write().unwrap_or_else(|e| e.into_inner());
            rts.insert(src.id.clone(), Arc::new(SourceRuntime::from_config(&src)));
        }

        if src.kind == AudioSourceKind::SystemDevice && src.enabled {
            self.reconcile_streams();
        }
        Ok(src)
    }

    /// One-click helper to enable the computer's default local microphone immediately.
    pub fn enable_local_mic(&self, route_to_track: Option<String>) -> Result<AudioInputSourceConfig> {
        let inv = self.rescan_devices();
        let def_name = inv
            .default_input_name
            .clone()
            .or_else(|| inv.inputs.first().map(|d| d.name.clone()))
            .ok_or_else(|| {
                NaveMixError::Audio(
                    "No system audio input device detected. Connect a microphone or use Add Browser Mic.".into(),
                )
            })?;
        let def_id = inv
            .default_input_id
            .clone()
            .or_else(|| inv.inputs.first().map(|d| d.id.clone()));

        let mut settings = self.store.get();
        if let Some(existing) = settings.sources.iter_mut().find(|s| {
            s.kind == AudioSourceKind::SystemDevice
                && (s.device_id.as_deref() == Some("default")
                    || s.device_id == def_id
                    || s.device_name.eq_ignore_ascii_case(&def_name))
        }) {
            existing.enabled = true;
            existing.muted = false;
            if let Some(track) = route_to_track.filter(|t| !t.trim().is_empty()) {
                existing.route_to_track = Some(track);
            }
            let out = existing.clone();
            self.store.save(settings);
            self.reconcile_streams();
            return Ok(out);
        }

        self.add_source(AddAudioSourceRequest {
            label: Some(format!("Local Mic ({def_name})")),
            kind: AudioSourceKind::SystemDevice,
            device_id: def_id.or_else(|| Some("default".into())),
            device_name: def_name,
            channel_mode: ChannelSelection::All,
            channel: 1,
            gain_db: 0.0,
            enabled: true,
            role: if route_to_track.is_some() {
                AudioInputRole::ChannelInput
            } else {
                AudioInputRole::RoomMic
            },
            route_to_track,
        })
    }

    pub fn update_source(
        &self,
        id: &str,
        patch: UpdateAudioSourceRequest,
    ) -> Result<AudioInputSourceConfig> {
        let mut settings = self.store.get();
        let Some(src) = settings.sources.iter_mut().find(|s| s.id == id) else {
            return Err(NaveMixError::NotFound(format!(
                "Audio input source '{id}' not found."
            )));
        };

        let mut needs_stream_rebuild = false;

        if let Some(lbl) = patch.label {
            let clean = lbl.trim();
            if !clean.is_empty() {
                src.label = clean.to_string();
            }
        }
        if let Some(did) = patch.device_id {
            if src.device_id != did {
                needs_stream_rebuild = true;
            }
            src.device_id = did;
        }
        if let Some(dname) = patch.device_name {
            let clean = dname.trim();
            if !clean.is_empty() && src.device_name != clean {
                src.device_name = clean.to_string();
                needs_stream_rebuild = true;
            }
        }
        if let Some(cm) = patch.channel_mode {
            src.channel_mode = cm;
        }
        if let Some(ch) = patch.channel {
            src.channel = ch.max(1);
        }
        if let Some(g) = patch.gain_db {
            src.gain_db = round_n(g.clamp(-24.0, 24.0), 1);
        }
        if let Some(en) = patch.enabled {
            if src.enabled != en {
                needs_stream_rebuild = true;
            }
            src.enabled = en;
        }
        if let Some(m) = patch.muted {
            src.muted = m;
        }
        if let Some(r) = patch.role {
            src.role = r;
        }
        if let Some(rt_opt) = patch.route_to_track {
            src.route_to_track = rt_opt
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }

        let updated = src.clone();
        self.store.save(settings);

        // Live atomic parameter update (glitch-free!)
        if let Some(rt) = self
            .runtimes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
        {
            rt.sync_params(&updated);
        }

        if needs_stream_rebuild && updated.kind == AudioSourceKind::SystemDevice {
            self.reconcile_streams();
        }

        Ok(updated)
    }

    pub fn remove_source(&self, id: &str) -> Result<()> {
        let mut settings = self.store.get();
        let before = settings.sources.len();
        let was_system = settings
            .sources
            .iter()
            .find(|s| s.id == id)
            .is_some_and(|s| s.kind == AudioSourceKind::SystemDevice);
        settings.sources.retain(|s| s.id != id);
        if settings.sources.len() == before {
            return Err(NaveMixError::NotFound(format!(
                "Audio input source '{id}' not found."
            )));
        }
        self.store.save(settings);
        self.runtimes
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        if was_system {
            self.reconcile_streams();
        }
        Ok(())
    }

    /// Bind or unbind an audio input source to a specific mixer track name (from ChannelDrawer).
    pub fn set_route_for_track(&self, track_name: &str, source_id: Option<&str>) -> Result<()> {
        let mut settings = self.store.get();
        for src in &mut settings.sources {
            if src
                .route_to_track
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(track_name))
                && source_id != Some(src.id.as_str())
            {
                src.route_to_track = None;
            }
            if source_id == Some(src.id.as_str()) {
                src.route_to_track = Some(track_name.to_string());
                src.role = AudioInputRole::ChannelInput;
            }
        }
        self.store.save(settings);
        Ok(())
    }

    pub fn update_monitor_settings(
        &self,
        enabled: Option<bool>,
        output_device: Option<Option<String>>,
        volume_db: Option<f64>,
    ) -> AudioInputSettings {
        let mut settings = self.store.get();
        let mut rebuild = false;
        if let Some(en) = enabled {
            if settings.monitor_enabled != en {
                rebuild = true;
            }
            settings.monitor_enabled = en;
        }
        if let Some(dev) = output_device {
            let clean = dev.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            if settings.monitor_output_device != clean {
                rebuild = true;
            }
            settings.monitor_output_device = clean;
        }
        if let Some(v) = volume_db {
            settings.monitor_volume_db = round_n(v.clamp(-60.0, 6.0), 1);
            self.monitor_gain.store(
                db_to_linear(settings.monitor_volume_db).to_bits(),
                Ordering::Relaxed,
            );
        }
        let saved = self.store.save(settings);
        if rebuild {
            self.reconcile_streams();
        }
        saved
    }

    /// Ingest live audio telemetry frames computed in a local or remote browser (Web Audio API).
    pub fn ingest_browser_telemetry(&self, frames: Vec<BrowserAudioFrame>) -> usize {
        let settings = self.store.get();
        let gain_map: HashMap<&str, f64> = settings
            .sources
            .iter()
            .map(|s| (s.id.as_str(), s.gain_db))
            .collect();
        let rts = self.runtimes.read().unwrap_or_else(|e| e.into_inner());
        let mut updated = 0usize;

        for f in frames {
            let Some(rt) = rts.get(&f.source_id) else {
                continue;
            };
            let gain_db = gain_map.get(f.source_id.as_str()).copied().unwrap_or(0.0);
            let raw_peak_db = f
                .peak_dbfs
                .unwrap_or_else(|| linear_to_dbfs(f.peak.clamp(0.0, 1.5)));
            let raw_rms_db = f
                .rms_dbfs
                .unwrap_or_else(|| linear_to_dbfs(f.average.clamp(0.0, 1.5)));
            let peak_dbfs = round_n((raw_peak_db + gain_db).clamp(-90.0, 0.0), 1);
            let rms_dbfs = round_n((raw_rms_db + gain_db).clamp(-90.0, 0.0), 1);
            let clipping = f.clipping || peak_dbfs >= -0.2;

            let reading = AudioInputMeterReading {
                source_id: f.source_id,
                active: true,
                peak: round_n(dbfs_to_meter(peak_dbfs), 3),
                average: round_n(dbfs_to_meter(rms_dbfs), 3),
                peak_dbfs,
                rms_dbfs,
                clipping,
                spectrum: f.spectrum,
                ringing_hz: f.ringing_hz,
                error: None,
            };
            *rt.browser_telemetry
                .write()
                .unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), reading));
            updated += 1;
        }
        updated
    }

    pub fn live_readings(&self) -> Vec<AudioInputMeterReading> {
        let settings = self.store.get();
        let rts = self.runtimes.read().unwrap_or_else(|e| e.into_inner());
        settings
            .sources
            .iter()
            .map(|src| {
                if let Some(rt) = rts.get(&src.id) {
                    rt.read_meter(src.kind)
                } else {
                    AudioInputMeterReading {
                        source_id: src.id.clone(),
                        active: false,
                        peak: 0.0,
                        average: 0.0,
                        peak_dbfs: -90.0,
                        rms_dbfs: -90.0,
                        clipping: false,
                        spectrum: AudioInputSpectrum::default(),
                        ringing_hz: None,
                        error: None,
                    }
                }
            })
            .collect()
    }

    /// Map active, non-muted audio input readings keyed by lowercase patched track name.
    pub fn patched_track_readings(&self) -> HashMap<String, (AudioInputSourceConfig, AudioInputMeterReading)> {
        let settings = self.store.get();
        let readings = self.live_readings();
        let mut out: HashMap<String, (AudioInputSourceConfig, AudioInputMeterReading)> = HashMap::new();
        for (src, r) in settings.sources.into_iter().zip(readings) {
            if let Some(ref track) = src.route_to_track {
                let key = track.to_ascii_lowercase();
                // If multiple sources patch to the same track, keep the loudest active one
                let replace = match out.get(&key) {
                    None => true,
                    Some((_, prev)) => r.active && (!prev.active || r.peak > prev.peak),
                };
                if replace {
                    out.insert(key, (src, r));
                }
            }
        }
        out
    }

    pub fn status_payload(&self) -> Value {
        let inv = self.inventory();
        let settings = self.store.get();
        let readings = self.live_readings();
        let rts = self.runtimes.read().unwrap_or_else(|e| e.into_inner());

        let mut sources_view = Vec::with_capacity(settings.sources.len());
        for (src, meter) in settings.sources.iter().zip(readings.iter()) {
            let dev_meta = inv.inputs.iter().find(|d| {
                src.device_id.as_deref() == Some(d.id.as_str())
                    || d.name.eq_ignore_ascii_case(&src.device_name)
            });
            let live_sr = rts
                .get(&src.id)
                .map(|rt| rt.sample_rate.load(Ordering::Relaxed))
                .unwrap_or(0);
            let live_ch = rts
                .get(&src.id)
                .map(|rt| rt.device_channels.load(Ordering::Relaxed))
                .unwrap_or(0);

            sources_view.push(json!({
                "id": src.id,
                "label": src.label,
                "kind": src.kind,
                "device_id": src.device_id,
                "device_name": src.device_name,
                "channel_mode": src.channel_mode,
                "channel": src.channel,
                "gain_db": src.gain_db,
                "enabled": src.enabled,
                "muted": src.muted,
                "role": src.role,
                "route_to_track": src.route_to_track,
                "device_channels": dev_meta.map(|d| d.channels).unwrap_or(live_ch.max(1)),
                "sample_rate": dev_meta.map(|d| d.sample_rate).unwrap_or(if live_sr > 0 { live_sr } else { 48_000 }),
                "category": if src.kind == AudioSourceKind::BrowserInput {
                    "Browser / Remote Mic".to_string()
                } else {
                    dev_meta.map(|d| d.category.clone()).unwrap_or_else(|| "Audio Input".into())
                },
                "meter": meter,
            }));
        }

        let active_count = readings.iter().filter(|r| r.active).count();
        let clipping = readings.iter().any(|r| r.clipping);

        json!({
            "host_name": inv.host_name,
            "default_input_id": inv.default_input_id,
            "default_input_name": inv.default_input_name,
            "default_output_id": inv.default_output_id,
            "default_output_name": inv.default_output_name,
            "available_inputs": inv.inputs,
            "available_outputs": inv.outputs,
            "sources": sources_view,
            "active_count": active_count,
            "clipping": clipping,
            "monitor_enabled": settings.monitor_enabled,
            "monitor_output_device": settings.monitor_output_device,
            "monitor_volume_db": settings.monitor_volume_db,
        })
    }

    /// Compact summary included inside `/api/state` for HeaderBar, ChannelDrawer, and ChannelStrip.
    pub fn summary_payload(&self) -> Value {
        let inv = self.inventory();
        let settings = self.store.get();
        let readings = self.live_readings();
        let active_count = readings.iter().filter(|r| r.active).count();
        let enabled_count = settings.sources.iter().filter(|s| s.enabled).count();
        let max_peak = readings
            .iter()
            .map(|r| r.peak)
            .fold(0.0_f64, f64::max);
        let clipping = readings.iter().any(|r| r.clipping);

        let sources: Vec<Value> = settings
            .sources
            .iter()
            .zip(readings.iter())
            .map(|(s, r)| {
                json!({
                    "id": s.id,
                    "label": s.label,
                    "kind": s.kind,
                    "device_name": s.device_name,
                    "channel_mode": s.channel_mode,
                    "channel": s.channel,
                    "enabled": s.enabled,
                    "muted": s.muted,
                    "role": s.role,
                    "route_to_track": s.route_to_track,
                    "active": r.active,
                    "peak": r.peak,
                    "peak_dbfs": r.peak_dbfs,
                    "clipping": r.clipping,
                    "ringing_hz": r.ringing_hz,
                })
            })
            .collect();

        json!({
            "host_name": inv.host_name,
            "detected_count": inv.inputs.len(),
            "default_mic": inv.default_input_name,
            "total_count": settings.sources.len(),
            "enabled_count": enabled_count,
            "active_count": active_count,
            "max_peak": round_n(max_peak, 3),
            "clipping": clipping,
            "monitor_enabled": settings.monitor_enabled,
            "sources": sources,
        })
    }

    pub fn diagnostics(&self) -> Vec<DiagnosticItem> {
        let settings = self.store.get();
        let readings = self.live_readings();
        let mut out = Vec::new();
        for (src, r) in settings.sources.iter().zip(readings.iter()) {
            if !src.enabled || src.muted {
                continue;
            }
            let target = src
                .route_to_track
                .clone()
                .unwrap_or_else(|| src.label.clone());
            if r.clipping {
                out.push(DiagnosticItem {
                    severity: "critical".into(),
                    track: target.clone(),
                    code: "audio_input_clipping".into(),
                    message: format!(
                        "Live audio input \"{}\" ({}) is clipping ({:.1} dBFS) — turn down the preamp or input trim.",
                        src.label, src.device_name, r.peak_dbfs
                    ),
                });
            }
            if let Some(hz) = r.ringing_hz {
                out.push(DiagnosticItem {
                    severity: "warning".into(),
                    track: target,
                    code: "feedback_ringing".into(),
                    message: format!(
                        "Possible feedback/ringing detected on \"{}\" near {:.0} Hz — try a gentle narrow cut there.",
                        src.label, hz
                    ),
                });
            }
        }
        out
    }

    pub fn session_notes_section(&self) -> Option<String> {
        let settings = self.store.get();
        let inv = self.inventory();
        if settings.sources.is_empty() && inv.inputs.is_empty() {
            return None;
        }
        let readings = self.live_readings();
        let mut lines = Vec::new();
        lines.push(format!(
            "Live Audio Inputs ({} host, {} detected OS devices, {} configured sources):",
            inv.host_name,
            inv.inputs.len(),
            settings.sources.len()
        ));
        if settings.sources.is_empty() {
            let names: Vec<String> = inv
                .inputs
                .iter()
                .take(6)
                .map(|d| format!("{} ({}ch)", d.name, d.channels))
                .collect();
            lines.push(format!("  No active sources yet. Detected: {}", names.join(", ")));
            return Some(lines.join("\n"));
        }

        for (src, r) in settings.sources.iter().zip(readings.iter()) {
            let ch_desc = match src.channel_mode {
                ChannelSelection::All => "All ch".to_string(),
                ChannelSelection::Mono => format!("Ch {}", src.channel),
                ChannelSelection::Stereo => format!("Ch {}/{}", src.channel, src.channel + 1),
            };
            let dest = src
                .route_to_track
                .as_deref()
                .map(|t| format!("patched -> \"{t}\""))
                .unwrap_or_else(|| src.role.label().to_string());
            let state = if !src.enabled {
                "paused".to_string()
            } else if src.muted {
                "MUTED".to_string()
            } else if let Some(ref err) = r.error {
                format!("ERROR: {err}")
            } else if r.active {
                let clip = if r.clipping { " CLIPPING" } else { "" };
                let ring = r
                    .ringing_hz
                    .map(|hz| format!(" | RINGING ~{hz:.0} Hz"))
                    .unwrap_or_default();
                let spec = format!(
                    "sub {:.0}% low {:.0}% lmid {:.0}% hmid {:.0}% air {:.0}%",
                    r.spectrum.sub * 100.0,
                    r.spectrum.low * 100.0,
                    r.spectrum.low_mid * 100.0,
                    r.spectrum.high_mid * 100.0,
                    r.spectrum.high * 100.0,
                );
                format!(
                    "LIVE peak {:.1} dBFS, rms {:.1} dBFS{clip} | spectrum [{spec}]{ring}",
                    r.peak_dbfs, r.rms_dbfs
                )
            } else {
                "waiting for signal".to_string()
            };
            lines.push(format!(
                "  - \"{}\" [{} · {}, trim {:+.1} dB, {}]: {state}",
                src.label, src.device_name, ch_desc, src.gain_db, dest
            ));
        }
        Some(lines.join("\n"))
    }
}

impl Drop for AudioInputManager {
    fn drop(&mut self) {
        if let Ok(guard) = self.cmd_tx.lock()
            && let Some(ref tx) = *guard
        {
            let _ = tx.send(EngineCmd::Shutdown);
        }
    }
}
