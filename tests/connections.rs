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
    let info = encode_osc_message("/xinfo", &[OscArg::Str("Test desk".into())]);
    let good = reply_once(socket.try_clone().unwrap(), info.clone());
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
    tokio::time::sleep(wait).await;
    let good = reply_once(socket, info);
    assert!(app.snapshot().connected);
    good.join().unwrap();
    assert!(Arc::ptr_eq(&connected, &app.backend()));
    assert_eq!(app.snapshot().tracks.len(), 24);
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
