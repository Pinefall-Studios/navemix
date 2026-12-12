use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use navemix::{
    ai::providers::DemoRuleProvider,
    app::NaveMixApp,
    backends::{
        osc_mixer::{OscArg, encode_osc_message},
        simulated::SimulatedBackend,
    },
    server::create_router,
};
use serde_json::{Value, json};
use std::{net::UdpSocket, sync::Arc};
use tower::ServiceExt;

async fn booth(dir: &tempfile::TempDir) -> Arc<NaveMixApp> {
    NaveMixApp::create(
        Some(Arc::new(SimulatedBackend::new())),
        Some(Arc::new(DemoRuleProvider)),
        Some(dir.path()),
        false,
    )
    .await
}

async fn post(router: &Router, path: &str, payload: Value, expected: u16) -> Value {
    let req = Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let body: Value =
        serde_json::from_slice(&to_bytes(res.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(status, expected, "{body}");
    body
}

#[tokio::test]
async fn practice_choice_is_remembered_across_desktop_ports() {
    let dir = tempfile::tempdir().unwrap();
    let app = booth(&dir).await;
    assert_eq!(app.state_payload()["setup_needed"], true);
    let router = create_router(app, None, None);
    post(&router, "/api/setup/finish", json!({}), 200).await;
    assert_eq!(booth(&dir).await.state_payload()["setup_needed"], false);
}

#[tokio::test]
async fn failed_midi_connections_remain_visible_until_explicit_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let app = booth(&dir).await;
    let router = create_router(app.clone(), None, None);
    let path = "/api/midi/config";
    let missing = post(
        &router,
        path,
        json!({"input_port":"Missing A", "output_port":"Missing B"}),
        200,
    )
    .await;
    assert!(missing["midi"]["input_error"].is_string());
    assert!(missing["midi"]["output_error"].is_string());
    assert!(missing["state"]["midi"]["connected_input"].is_null());
    let result = post(&router, path, json!({"input_port":null}), 200).await;
    assert_eq!(result["midi"]["saved_output"], "Missing B");
    assert!(result["midi"]["saved_input"].is_null());
    assert!(result["midi"]["input_error"].is_null());
    post(&router, path, json!({"output_port":null}), 200).await;
    let restored = booth(&dir).await;
    assert!(restored.midi_settings.get().input_port.is_none());
    assert!(restored.midi_settings.get().output_port.is_none());
}

fn reply_once(socket: UdpSocket, packet: Vec<u8>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut bytes = [0; 512];
        let (n, addr) = socket.recv_from(&mut bytes).unwrap();
        assert_eq!(&bytes[..n], &encode_osc_message("/xinfo", &[]));
        socket.send_to(&packet, addr).unwrap();
    })
}

#[tokio::test]
async fn verify_a_board_before_switching_and_recover_without_resetting_it() {
    let dir = tempfile::tempdir().unwrap();
    let app = booth(&dir).await;
    let router = create_router(app.clone(), None, None);
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    let cfg = json!({"backend":"x32","host":"127.0.0.1","port":port,"channels":24,"require_connection":true});
    let path = "/api/console/config";
    let bad = reply_once(socket.try_clone().unwrap(), b"unrelated response".to_vec());
    post(&router, path, cfg.clone(), 503).await;
    bad.join().unwrap();
    assert_eq!(app.snapshot().backend, "simulated");
    assert_eq!(app.console_settings.get().backend, "auto");
    let good = x32_connect(socket.try_clone().unwrap(), 24, 0.7);
    let result = post(&router, path, cfg, 200).await;
    good.join().unwrap();
    assert_eq!(result["state"]["live"]["connected"], true);
    assert_eq!(result["state"]["live"]["backend"], "x32");
    let connected = app.backend();
    let wait = std::time::Duration::from_millis(3100);
    tokio::time::sleep(wait).await;
    let bad = reply_once(socket.try_clone().unwrap(), vec![]);
    assert!(!app.snapshot().connected);
    bad.join().unwrap();
    post(
        &router,
        "/api/live",
        json!({"cmd":"set_volume","args":{"track_index":0,"db":-18}}),
        503,
    )
    .await;
    assert_eq!(app.snapshot().tracks[0].volume_db, -2.0);
    tokio::time::sleep(wait).await;
    let good = x32_connect(socket, 24, 0.5);
    assert!(app.snapshot().connected);
    good.join().unwrap();
    assert!(Arc::ptr_eq(&connected, &app.backend()));
    assert_eq!(app.snapshot().tracks.len(), 24);
    assert_eq!(app.snapshot().tracks[0].volume_db, -10.0);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn coremidi_hotplug_reopens_saved_input_while_output_stays_connected() {
    use midir::{
        MidiInput, MidiOutput,
        ext::{VirtualInput, VirtualOutput},
    };
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
    };
    use tokio::time::{Duration, sleep, timeout};

    // A port created in this process is immediately visible in CoreMIDI's local cache.
    // Replug from another process to exercise actual device change notifications.
    const SOURCE: &str = "NAVEMIX_TEST_VIRTUAL_SOURCE";
    if let Ok(name) = std::env::var(SOURCE) {
        let mut source = MidiOutput::new("Controller simulator")
            .unwrap()
            .create_virtual(&name)
            .unwrap();
        let mut byte = [0u8];
        if std::io::stdin().read_exact(&mut byte).is_ok() {
            source.send(&[0xb0, 43, 64]).unwrap();
            let _ = std::io::stdin().read_exact(&mut byte);
        }
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let app = booth(&dir).await;
    let name = format!("NaveMix-test-{}", std::process::id());
    let new_input = || {
        MidiOutput::new("Booth-test")
            .unwrap()
            .create_virtual(&name)
            .unwrap()
    };
    let input = new_input();
    let _output = MidiInput::new("Booth-test")
        .unwrap()
        .create_virtual(&name, |_, _, _| {}, ())
        .unwrap();
    let status = app.midi.status_payload();
    let find = |key: &str| {
        status[key]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|v| v.as_str().filter(|p| p.contains(&name)))
            .unwrap()
            .to_owned()
    };
    let source = find("available_inputs");
    let out = find("available_outputs");
    let start = app
        .midi
        .update_config(
            Some(Some(source.clone())),
            Some(Some(out.clone())),
            None,
            None,
            None,
            false,
        )
        .unwrap();
    assert_eq!(start["connected_input"], source);
    let wait = async |expected: Value| {
        timeout(Duration::from_secs(6), async {
            loop {
                let status = app.midi.connection_summary();
                assert_eq!(status["connected_output"], out);
                if status["connected_input"] == expected {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
    };
    drop(input);
    wait(Value::Null).await;
    let mut replacement = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "coremidi_hotplug_reopens_saved_input_while_output_stays_connected",
        ])
        .env(SOURCE, &name)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait(json!(source)).await;
    replacement.stdin.as_mut().unwrap().write_all(&[1]).unwrap();
    timeout(Duration::from_secs(2), async {
        while app.midi.status_payload()["activity"][0]["number"] != 43 {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    drop(replacement.stdin.take());
    assert!(replacement.wait().unwrap().success());
}

#[tokio::test]
async fn automatic_selection_cannot_replace_an_active_rig_or_saved_midi_input() {
    let dir = tempfile::tempdir().unwrap();
    let app = booth(&dir).await;
    let router = create_router(app.clone(), None, None);
    app.direct_command("play", &json!({})).unwrap();
    post(&router, "/api/console/config", json!({
        "backend":"x32","host":"127.0.0.1","port":10023,"from_practice":true,"require_connection":true
    }), 409).await;
    assert!(app.snapshot().is_playing);
    post(
        &router,
        "/api/midi/config",
        json!({"input_port":"Booth"}),
        200,
    )
    .await;
    post(
        &router,
        "/api/midi/config",
        json!({"input_port":"Duplicate","only_if_unset":true}),
        409,
    )
    .await;
    assert_eq!(app.midi.connection_summary()["saved_input"], "Booth");
}

/// Reply to discovery and channel reads, but never echo writes back as confirmation.
/// Channel 1 has a custom name, a known level and an inverted mute switch.
fn x32_connect(socket: UdpSocket, count: usize, fader: f32) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut bytes = [0; 512];
        let (n, addr) = socket.recv_from(&mut bytes).unwrap();
        assert_eq!(&bytes[..n], b"/xinfo\0\0,\0\0\0");
        socket
            .send_to(
                b"/xinfo\0\0,ssss\0\0\x00127.0.0.1\0\0\0Booth\0\0\0X32\x004.09\0\0\0\0",
                addr,
            )
            .unwrap();
        for _ in 0..count * 4 {
            let (n, addr) = socket.recv_from(&mut bytes).unwrap();
            assert!(
                bytes[..n].ends_with(b",\0\0\0"),
                "unexpected write during connect"
            );
            let name = std::str::from_utf8(bytes[..n].split(|&b| b == 0).next().unwrap()).unwrap();
            let arg = match name {
                "/ch/01/config/name" => OscArg::Str("Lead Vox".into()),
                "/ch/01/mix/fader" => OscArg::Float(fader),
                "/ch/01/mix/on" => OscArg::Int(0),
                "/ch/01/mix/pan" => OscArg::Float(0.25),
                "/ch/02/mix/fader" => OscArg::Float(f32::NAN),
                _ => continue,
            };
            socket
                .send_to(&encode_osc_message(name, &[arg]), addr)
                .unwrap();
        }
    })
}

// Parse scalar messages independently of the driver's OSC encoder.
fn receive_control(socket: &UdpSocket) -> (String, f32) {
    let mut buf = [0; 256];
    let n = socket.recv(&mut buf).unwrap();
    let path = std::str::from_utf8(buf[..n].split(|&b| b == 0).next().unwrap()).unwrap();
    let value = buf[n - 4..n].try_into().unwrap();
    let scalar = match &buf[n - 8..n - 4] {
        b",f\0\0" => f32::from_be_bytes(value),
        b",i\0\0" => i32::from_be_bytes(value) as f32,
        tags => panic!("Unexpected OSC tags {tags:?}"),
    };
    (path.into(), scalar)
}

#[tokio::test]
async fn x32_controls_reach_the_intended_channel_and_fx_return() {
    let dir = tempfile::tempdir().unwrap();
    let app = booth(&dir).await;
    let router = create_router(app.clone(), None, None);
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .unwrap();
    let peer = x32_connect(socket.try_clone().unwrap(), 32, 0.7);
    let cfg = json!({"backend":"x32","host":"127.0.0.1","port":socket.local_addr().unwrap().port(),"channels":32,"require_connection":true});
    post(&router, "/api/console/config", cfg, 200).await;
    peer.join().unwrap();
    let live = app.snapshot();
    assert_eq!(live.tracks.len(), 32);
    let lead = &live.tracks[0];
    assert_eq!(lead.name, "Lead Vox");
    assert_eq!(lead.volume_db, -2.0);
    assert!(lead.mute);
    assert_eq!(lead.pan, -0.5);
    assert_eq!(live.tracks[1].volume_db, -10.0);
    assert_eq!(lead.eq.as_ref().unwrap().bands.len(), 4);

    for (cmd, args, path, expected) in [
        (
            "set_volume",
            json!({"track_index":31,"db":0}),
            "/ch/32/mix/fader",
            0.75,
        ),
        (
            "set_volume",
            json!({"track_index":0,"db":-65}),
            "/ch/01/mix/fader",
            25.0 / 480.0,
        ),
        (
            "set_mute",
            json!({"track_index":0,"on":false}),
            "/ch/01/mix/on",
            1.0,
        ),
        (
            "set_send",
            json!({"track_index":1,"return_index":0,"db":-20}),
            "/ch/02/mix/01/level",
            0.375,
        ),
        (
            "set_pan",
            json!({"track_index":0,"is_return":true,"pan":0.25}),
            "/fxrtn/01/mix/pan",
            0.625,
        ),
        (
            "set_mute",
            json!({"track_index":0,"is_return":true,"on":true}),
            "/fxrtn/01/mix/on",
            0.0,
        ),
    ] {
        post(&router, "/api/live", json!({"cmd":cmd,"args":args}), 200).await;
        let (address, value) = receive_control(&socket);
        assert_eq!(address, path);
        assert!((value - expected).abs() < 0.00001);
    }
    assert_eq!(app.snapshot().tracks[0].pan, -0.5);
    assert_eq!(app.snapshot().returns[0].pan, 0.25);
    for (cmd, args) in [
        (
            "set_eq_band",
            json!({"track_index":4,"band":6,"on":true,"gain_db":3}),
        ),
        (
            "set_mute",
            json!({"track_index":2,"is_return":true,"on":true}),
        ),
        ("set_volume", json!({"track_index":32,"db":0})),
    ] {
        post(&router, "/api/live", json!({"cmd":cmd,"args":args}), 400).await;
    }
    let proposal = post(
        &router,
        "/api/proposals",
        json!({
            "actions": [{
                "action": "set_eq", "track": "Lead Vox", "flat_first": true,
                "bands": [
                    {"band": 2, "type": "bell", "gain_db": -2.0},
                    {"band": 6, "type": "bell", "gain_db": -3.0}
                ]
            }]
        }),
        200,
    )
    .await;
    let id = proposal["proposal"]["id"].as_str().unwrap();
    let result = post(
        &router,
        &format!("/api/proposals/{id}/apply"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(result["proposals"][id]["status"], "incomplete");
    // Even a reset from the rejected proposal would precede the expected EQ messages.
    app.direct_command("set_eq_band",&json!({"track_index":0,"is_return":true,"band":3,"type":"bell","on":true,"freq_hz":2000,"gain_db":-3,"q":2})).unwrap();
    let mut eq = std::collections::HashMap::new();
    for _ in 0..5 {
        let (key, value) = receive_control(&socket);
        eq.insert(key, value);
    }
    assert_eq!(eq["/fxrtn/01/eq/3/type"], 2.0);
    assert!((eq["/fxrtn/01/eq/3/f"] - 2.0 / 3.0).abs() < 0.0001);
    assert!((eq["/fxrtn/01/eq/3/g"] - 0.4).abs() < 0.0001);
    assert!((eq["/fxrtn/01/eq/3/q"] - 0.458979).abs() < 0.0001);
    assert_eq!(eq["/fxrtn/01/eq/on"], 1.0);
    app.direct_command(
        "set_eq_band",
        &json!({"track_index":0,"band":1,"type":"low cut","on":true,"freq_hz":100}),
    )
    .unwrap();
    let (address, value) = receive_control(&socket);
    assert_eq!(address, "/ch/01/preamp/hpf");
    assert!((value - 0.537244).abs() < 0.0001);
    assert_eq!(receive_control(&socket), ("/ch/01/preamp/hpon".into(), 1.0));
}
