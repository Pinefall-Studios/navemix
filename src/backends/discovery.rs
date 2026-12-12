//! Church sound console catalog, native protocol connection probes, LAN discovery scanner, and local IPv4 discovery.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backends::osc_mixer::{decode_osc_strings, encode_osc_message, is_info_reply};

#[derive(Debug, Clone, Serialize)]
pub struct ConsoleProbeResult {
    pub reachable: bool,
    pub backend: String,
    pub host: String,
    pub port: u16,
    pub latency_ms: u64,
    pub protocol: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredConsole {
    pub backend: String,
    pub label: String,
    pub channels: usize,
    pub host: String,
    pub port: u16,
    pub detail: String,
}

pub fn console_catalog() -> Vec<Value> {
    vec![
        json!({
            "id": "simulated",
            "brand": "NaveMix",
            "label": "Practice Rig (Simulated)",
            "subtitle": "Built-in Sunday worship set — safe for training & offline testing",
            "protocol": "Built-in Simulator",
            "default_host": "127.0.0.1",
            "default_port": 0,
            "default_channels": 10,
            "needs_network": false
        }),
        json!({
            "id": "ableton",
            "brand": "Ableton",
            "label": "Ableton Live 12",
            "subtitle": "Multitrack playback, live mics, EQ Eight & scenes via NaveMixLink",
            "protocol": "TCP JSON (:9877)",
            "default_host": "127.0.0.1",
            "default_port": 9877,
            "default_channels": 16,
            "needs_network": true
        }),
        json!({
            "id": "x32",
            "brand": "Behringer / Midas",
            "label": "Behringer X32 / Midas M32",
            "subtitle": "Full 32-channel FOH faders, mutes, pans, PEQ, MixBus sends & scenes",
            "protocol": "UDP OSC (:10023)",
            "default_host": "192.168.1.50",
            "default_port": 10023,
            "default_channels": 32,
            "needs_network": true
        }),
        json!({
            "id": "wing",
            "brand": "Behringer",
            "label": "Behringer WING",
            "subtitle": "40-channel WING console faders, mutes, sends & scribble strips",
            "protocol": "UDP OSC (:2223)",
            "default_host": "192.168.1.50",
            "default_port": 2223,
            "default_channels": 32,
            "needs_network": true
        }),
        json!({
            "id": "xair",
            "brand": "Behringer / Midas",
            "label": "Behringer X-Air (XR18 / XR16 / MR18)",
            "subtitle": "Compact rack digital mixer over church Wi-Fi or Ethernet",
            "protocol": "UDP OSC (:10024)",
            "default_host": "192.168.1.50",
            "default_port": 10024,
            "default_channels": 18,
            "needs_network": true
        }),
        json!({
            "id": "yamaha_rcp",
            "brand": "Yamaha",
            "label": "Yamaha TF / QL / CL / DM3 / DM7",
            "subtitle": "Official Yamaha Remote Control Protocol — faders, ON/mute, PEQ, mixes & scenes",
            "protocol": "TCP RCP (:49280)",
            "default_host": "192.168.0.128",
            "default_port": 49280,
            "default_channels": 32,
            "needs_network": true
        }),
        json!({
            "id": "ah_sq",
            "brand": "Allen & Heath",
            "label": "Allen & Heath SQ-5 / SQ-6 / SQ-7",
            "subtitle": "Official TCP MIDI NRPN faders, channel mutes, aux sends & scene recall",
            "protocol": "TCP MIDI (:51325)",
            "default_host": "192.168.1.70",
            "default_port": 51325,
            "default_channels": 32,
            "needs_network": true
        }),
        json!({
            "id": "ah_qu",
            "brand": "Allen & Heath",
            "label": "Allen & Heath Qu-16 / Qu-24 / Qu-32",
            "subtitle": "Official Qu TCP MIDI protocol for worship faders, mutes & scenes",
            "protocol": "TCP MIDI (:51325)",
            "default_host": "192.168.1.70",
            "default_port": 51325,
            "default_channels": 24,
            "needs_network": true
        }),
        json!({
            "id": "ah_avantis",
            "brand": "Allen & Heath",
            "label": "Allen & Heath Avantis / dLive",
            "subtitle": "Large-format sanctuary console via official TCP MIDI",
            "protocol": "TCP MIDI (:51326)",
            "default_host": "192.168.1.70",
            "default_port": 51326,
            "default_channels": 32,
            "needs_network": true
        }),
        json!({
            "id": "soundcraft_ui",
            "brand": "Soundcraft",
            "label": "Soundcraft Ui12 / Ui16 / Ui24R",
            "subtitle": "Network-controlled rack console — faders, mutes, pan, EQ & snapshots",
            "protocol": "HTTP/TCP (:80)",
            "default_host": "10.10.1.1",
            "default_port": 80,
            "default_channels": 24,
            "needs_network": true
        }),
        json!({
            "id": "osc_generic",
            "brand": "Custom",
            "label": "Generic OSC Console",
            "subtitle": "Any network mixer or DAW accepting standard OSC fader/mute messages",
            "protocol": "UDP OSC",
            "default_host": "192.168.1.50",
            "default_port": 8000,
            "default_channels": 16,
            "needs_network": true
        }),
    ]
}

fn resolve_socket(host: &str, port: u16) -> Option<SocketAddr> {
    format!("{host}:{port}").to_socket_addrs().ok()?.next()
}

/// Probe a specific console IP + port using its real native network protocol.
pub fn probe_console(backend: &str, host: &str, port: u16) -> ConsoleProbeResult {
    let t0 = Instant::now();
    match backend {
        "simulated" => ConsoleProbeResult {
            reachable: true,
            backend: "simulated".into(),
            host: "local".into(),
            port: 0,
            latency_ms: 0,
            protocol: "Built-in Simulator".into(),
            detail: "Practice Rig is always ready.".into(),
        },
        "x32" | "xair" | "wing" | "osc_generic" => {
            let info_addr = match backend {
                "wing" => "/?",
                "osc_generic" => "/info",
                _ => "/xinfo",
            };
            let pkt = encode_osc_message(info_addr, &[]);
            let res = UdpSocket::bind("0.0.0.0:0").and_then(|sock| {
                sock.set_read_timeout(Some(Duration::from_millis(650)))?;
                sock.connect(format!("{host}:{port}"))?;
                sock.send(&pkt)?;
                let mut buf = [0u8; 1024];
                let n = sock.recv(&mut buf)?;
                if !is_info_reply(info_addr, &buf[..n]) {
                    return Err(std::io::Error::other("Unexpected OSC reply"));
                }
                Ok(buf[..n].to_vec())
            });
            let elapsed = t0.elapsed().as_millis() as u64;
            match res {
                Ok(reply) => {
                    let parts: Vec<String> = decode_osc_strings(&reply)
                        .into_iter()
                        .filter(|s| !s.starts_with('/') && !s.starts_with(','))
                        .collect();
                    ConsoleProbeResult {
                        reachable: true,
                        backend: backend.into(),
                        host: host.into(),
                        port,
                        latency_ms: elapsed,
                        protocol: "UDP OSC".into(),
                        detail: if parts.is_empty() {
                            format!("Console responded over OSC ({elapsed} ms).")
                        } else {
                            format!("Connected: {}", parts.join(" · "))
                        },
                    }
                }
                Err(e) => ConsoleProbeResult {
                    reachable: false,
                    backend: backend.into(),
                    host: host.into(),
                    port,
                    latency_ms: elapsed,
                    protocol: "UDP OSC".into(),
                    detail: format!("No OSC response at {host}:{port} ({e}). Check console IP and firewall."),
                },
            }
        }
        "yamaha_rcp" => {
            let res = resolve_socket(host, port)
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid host"))
                .and_then(|addr| {
                    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(800))?;
                    s.set_read_timeout(Some(Duration::from_millis(800)))?;
                    s.write_all(b"devstatus runmode\n")?;
                    let mut r = BufReader::new(s.take(4096));
                    let mut line = String::new();
                    let _ = r.read_line(&mut line);
                    Ok(line.trim().to_string())
                });
            let elapsed = t0.elapsed().as_millis() as u64;
            match res {
                Ok(banner) => ConsoleProbeResult {
                    reachable: true,
                    backend: backend.into(),
                    host: host.into(),
                    port,
                    latency_ms: elapsed,
                    protocol: "Yamaha TCP RCP".into(),
                    detail: if banner.is_empty() {
                        format!("TCP RCP port open ({elapsed} ms).")
                    } else {
                        format!("Yamaha console replied: {banner}")
                    },
                },
                Err(e) => ConsoleProbeResult {
                    reachable: false,
                    backend: backend.into(),
                    host: host.into(),
                    port,
                    latency_ms: elapsed,
                    protocol: "Yamaha TCP RCP".into(),
                    detail: format!("Cannot reach Yamaha console at {host}:{port} ({e})."),
                },
            }
        }
        "ableton" => {
            let res = resolve_socket(host, port)
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid host"))
                .and_then(|addr| {
                    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(700))?;
                    s.set_read_timeout(Some(Duration::from_millis(700)))?;
                    s.write_all(b"{\"cmd\":\"ping\",\"args\":{}}\n")?;
                    let mut r = BufReader::new(s.take(4096));
                    let mut line = String::new();
                    r.read_line(&mut line)?;
                    Ok(line.trim().to_string())
                });
            let elapsed = t0.elapsed().as_millis() as u64;
            match res {
                Ok(line) if serde_json::from_str::<Value>(&line)
                    .is_ok_and(|reply| reply["ok"] == true && reply["result"] == "pong") => ConsoleProbeResult {
                    reachable: true,
                    backend: "ableton".into(),
                    host: host.into(),
                    port,
                    latency_ms: elapsed,
                    protocol: "NaveMixLink TCP".into(),
                    detail: format!("Ableton Live 12 NaveMixLink responding ({elapsed} ms)."),
                },
                Ok(_) | Err(_) => ConsoleProbeResult {
                    reachable: false,
                    backend: "ableton".into(),
                    host: host.into(),
                    port,
                    latency_ms: elapsed,
                    protocol: "NaveMixLink TCP".into(),
                    detail: format!("NaveMixLink not listening on {host}:{port}. Open Ableton Live and enable NaveMixLink in MIDI Control Surfaces."),
                },
            }
        }
        _ => {
            let res = resolve_socket(host, port)
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid host"))
                .and_then(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(800)));
            let elapsed = t0.elapsed().as_millis() as u64;
            match res {
                Ok(_) => ConsoleProbeResult {
                    reachable: true,
                    backend: backend.into(),
                    host: host.into(),
                    port,
                    latency_ms: elapsed,
                    protocol: "TCP".into(),
                    detail: format!("Console port {host}:{port} is open and reachable ({elapsed} ms)."),
                },
                Err(e) => ConsoleProbeResult {
                    reachable: false,
                    backend: backend.into(),
                    host: host.into(),
                    port,
                    latency_ms: elapsed,
                    protocol: "TCP".into(),
                    detail: format!("Cannot reach {host}:{port} ({e})."),
                },
            }
        }
    }
}

/// Fast non-blocking network scan for locally running Ableton Live and broadcast-discoverable Behringer X32/X-Air/WING consoles.
pub fn scan_church_network() -> Vec<DiscoveredConsole> {
    let mut found = Vec::new();

    // 1. Check localhost Ableton Live NaveMixLink
    let ab = probe_console("ableton", "127.0.0.1", 9877);
    if ab.reachable {
        found.push(DiscoveredConsole {
            backend: "ableton".into(),
            label: "Ableton Live 12 (Local)".into(),
            channels: 16,
            host: "127.0.0.1".into(),
            port: 9877,
            detail: ab.detail,
        });
    }

    // 2. UDP broadcast discovery for Behringer X32 (:10023), X-Air (:10024), and WING (:2223)
    for (backend, label, port, addr) in [
        ("x32", "Behringer X32 / M32", 10023u16, "/xinfo"),
        ("xair", "Behringer X-Air / MR18", 10024u16, "/xinfo"),
        ("wing", "Behringer WING", 2223u16, "/?"),
    ] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            let _ = sock.set_broadcast(true);
            let _ = sock.set_read_timeout(Some(Duration::from_millis(320)));
            let pkt = encode_osc_message(addr, &[]);
            if sock.send_to(&pkt, format!("255.255.255.255:{port}")).is_ok() {
                let mut buf = [0u8; 1024];
                let deadline = Instant::now() + Duration::from_millis(320);
                while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                    if remaining.is_zero() || sock.set_read_timeout(Some(remaining)).is_err() {
                        break;
                    }
                    let Ok((n, peer)) = sock.recv_from(&mut buf) else { break };
                    if peer.port() != port || !is_info_reply(addr, &buf[..n]) {
                        continue;
                    }
                    let ip = peer.ip().to_string();
                    if !found.iter().any(|d| d.host == ip && d.port == port) {
                        let strs: Vec<String> = decode_osc_strings(&buf[..n])
                            .into_iter()
                            .filter(|s| !s.starts_with('/') && !s.starts_with(','))
                            .collect();
                        found.push(DiscoveredConsole {
                            backend: backend.into(),
                            label: label.into(),
                            channels: if backend == "xair" { 18 } else { 32 },
                            host: ip,
                            port,
                            detail: if strs.is_empty() {
                                "Discovered via UDP OSC broadcast".into()
                            } else {
                                strs.join(" · ")
                            },
                        });
                    }
                }
            }
        }
    }

    found
}

/// Discover non-loopback local IPv4 addresses so church volunteers can open NaveMix on an iPad/phone over Wi-Fi.
pub fn local_lan_ips() -> Vec<String> {
    let mut ips = Vec::new();

    // Primary outbound route IPv4 (no packets actually sent on UDP connect)
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
        && sock.connect("8.8.8.8:80").is_ok()
        && let Ok(local) = sock.local_addr()
        && let IpAddr::V4(v4) = local.ip()
        && !v4.is_loopback()
        && !v4.is_unspecified()
    {
        ips.push(v4.to_string());
    }

    // Also parse macOS/Linux ifconfig output if available to catch secondary Ethernet/Wi-Fi adapters
    #[cfg(unix)]
    if let Ok(out) = std::process::Command::new("ifconfig").output() {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("inet ")
                && let Some(ip_str) = rest.split_whitespace().next()
                && let Ok(ip) = ip_str.parse::<std::net::Ipv4Addr>()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ips.contains(&ip.to_string())
            {
                ips.push(ip.to_string());
            }
        }
    }

    ips
}
