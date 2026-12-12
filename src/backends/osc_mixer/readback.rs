//! Read the input strips on X32 connection and reconnection. Replies can arrive
//! in any order. Missing replies leave the previous value intact.
use super::{X32OscBackend, encode_osc_message};
use crate::models::round_n;
use std::collections::HashMap;
use std::net::UdpSocket;
use std::time::{Duration, Instant};

fn osc_string<'a>(bytes: &mut &'a [u8]) -> Option<&'a str> {
    let end = bytes.iter().position(|&b| b == 0)?;
    let text = std::str::from_utf8(&bytes[..end]).ok()?;
    *bytes = bytes.get((end + 1).next_multiple_of(4)..)?;
    Some(text)
}

fn normalized(bytes: &[u8]) -> Option<f64> {
    let n = f32::from_be_bytes(bytes.try_into().ok()?) as f64;
    (0.0..=1.0).contains(&n).then_some(n)
}

fn level_db(fader: f64) -> f64 {
    let db = if fader >= 0.5 {
        fader * 40.0 - 30.0
    } else if fader >= 0.25 {
        fader * 80.0 - 50.0
    } else if fader >= 0.0625 {
        fader * 160.0 - 70.0
    } else {
        fader * 480.0 - 90.0
    };
    round_n(db.max(-70.0), 2)
}

enum Reading {
    Name(String),
    Level(f64),
    Pan(f64),
    Mute(bool),
}

fn decode(mut packet: &[u8]) -> Option<(&str, Reading)> {
    let path = osc_string(&mut packet)?;
    let tag = osc_string(&mut packet)?;
    let value = match tag {
        ",s" if path.ends_with("/config/name") => {
            let name = osc_string(&mut packet)?;
            if name.chars().any(char::is_control) {
                return None;
            }
            Reading::Name(name.trim().to_owned())
        }
        ",f" if path.ends_with("/mix/fader") => Reading::Level(level_db(normalized(packet)?)),
        ",f" if path.ends_with("/mix/pan") => {
            Reading::Pan(round_n(normalized(packet)? * 2.0 - 1.0, 3))
        }
        ",i" if path.ends_with("/mix/on") => match i32::from_be_bytes(packet.try_into().ok()?) {
            0 => Reading::Mute(true),
            1 => Reading::Mute(false),
            _ => return None,
        },
        _ => return None,
    };
    Some((path, value))
}

impl X32OscBackend {
    pub(super) fn read_inputs(&self) -> std::io::Result<()> {
        let count = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tracks
            .len();
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.connect((self.host.as_str(), self.port))?;
        let mut pending = HashMap::new();
        for channel in 1..=count {
            for field in ["config/name", "mix/fader", "mix/pan", "mix/on"] {
                let path = format!("/ch/{channel:02}/{field}");
                socket.send(&encode_osc_message(&path, &[]))?;
                pending.insert(path, channel - 1);
            }
        }
        // One deadline for the entire desk, never one timeout per control.
        let deadline = Instant::now() + Duration::from_millis(200);
        let mut replies = Vec::new();
        let mut buf = [0; 512];
        while !pending.is_empty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            socket.set_read_timeout(Some(remaining))?;
            let Ok(n) = socket.recv(&mut buf) else { break };
            if let Some((path, value)) = decode(&buf[..n])
                && let Some(idx) = pending.remove(path)
            {
                replies.push((idx, value));
            }
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for (idx, reply) in replies {
            let tr = &mut state.tracks[idx];
            match reply {
                Reading::Name(name) => {
                    tr.name = if name.is_empty() {
                        format!("Ch {:02}", idx + 1)
                    } else {
                        name
                    }
                }
                Reading::Level(db) => tr.volume_db = db,
                Reading::Pan(pan) => tr.pan = pan,
                Reading::Mute(muted) => tr.mute = muted,
            }
        }
        Ok(())
    }
}
