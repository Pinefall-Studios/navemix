//! Comprehensive integration tests for NaveMix's Rust core, DSP, backends, AI guardrails, HTTP API, MCP, and evals.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use tower::ServiceExt;

use navemix::actions::{Action, Executor, parse_and_validate_actions, run_actions};
use navemix::ai::expert::validate_specialist_actions;
use navemix::ai::providers::DemoRuleProvider;
use navemix::ai::subscriptions::{
    AntigravitySubscriptionProvider, ChatGPTSubscriptionProvider, ClaudeSubscriptionProvider,
    GoogleSubscriptionProvider, envelope_json_schema,
};
use navemix::ai::{BoxFuture, EventCallback, LlmProvider, LlmReply, TokenUsage, resolve_provider};
use navemix::app::NaveMixApp;
use navemix::audio::{
    analyze_import_folder, detect_bpm_from_click, detect_song_key, generate_demo_song_folder,
    measure_file, mixdown_stems, read_vendor_als,
};
use navemix::audio_input::{
    analyze_spectrum_and_ringing, classify_device_category, db_to_linear, dbfs_to_meter,
    demux_frame_mono, demux_frame_stereo, linear_to_dbfs,
};
use navemix::backends::SessionBackend;
use navemix::backends::allen_heath::{db_to_ah_14bit, encode_ah_fader_nrpn, encode_ah_mute};
use navemix::backends::als_writer::{RigSpec, TrackSpec, render_als};
use navemix::backends::osc_mixer::{OscArg, db_to_x32_fader, decode_osc_strings, encode_osc_message};
use navemix::backends::simulated::SimulatedBackend;
use navemix::backends::soundcraft_ui::{db_to_soundcraft_ui, format_soundcraft_setd};
use navemix::backends::yamaha_rcp::{db_to_yamaha_rcp, format_rcp_command};
use navemix::eq::{EqBandUpdate, default_flat_eq, diagnose_eq, diagnose_session, evaluate_curve, merge_eq};
use navemix::evals::run_all_evals;
use navemix::mcp::{McpTarget, handle_rpc_request};
use navemix::midi::{MidiLearnRequest, encode_midi_feedback, parse_midi_bytes};
use navemix::models::{EqFilterType, FolderKey, MonitorMode, RiskLevel, TrackKind, db_to_percent, percent_to_db};
use navemix::parts::detect_stereo_pairs;
use navemix::server::create_router;
use navemix::storage::{
    AISettings, AISettingsStore, AudioInputSettingsStore, ChannelSelection, FolderMemory,
    ImportMemory, MidiMsgKind, MidiTargetAction, RoomMemory, SongMixMemory,
};

fn test_tempdir(tag: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("navemix_test_{tag}_"))
        .tempdir()
        .expect("tempdir")
}

#[test]
fn large_practice_rig_preserves_channel_and_return_addresses() {
    let rig = SimulatedBackend::with_channels(512);
    rig.set_volume(511, -12.3, false).unwrap();
    rig.set_volume(0, -6.5, true).unwrap();
    let snap = rig.snapshot();
    assert_eq!(snap.tracks.len(), 512);
    assert_eq!(snap.tracks[511].index, 511);
    assert_eq!(snap.tracks[511].name, "Channel 512");
    assert_eq!(snap.tracks[511].volume_db, -12.3);
    assert_eq!(snap.returns[0].volume_db, -6.5);
    assert_eq!(snap.tracks[0].volume_db, SimulatedBackend::new().snapshot().tracks[0].volume_db);
    assert_eq!(rig.live_meters().tracks.unwrap().len(), 512);
    assert_eq!(SimulatedBackend::with_channels(0).snapshot().tracks.len(), 10);
    assert_eq!(SimulatedBackend::with_channels(999).snapshot().tracks.len(), 512);
}

#[test]
fn fader_law_and_eq_diagnostics() {
    assert_eq!(db_to_percent(-70.0), 0);
    assert_eq!(db_to_percent(0.0), 80);
    assert_eq!(db_to_percent(6.0), 100);
    assert_eq!(db_to_percent(f64::NAN), 0);
    assert!((percent_to_db(80.0) - 0.0).abs() < 0.05);
    assert!((percent_to_db(0.0) - (-70.0)).abs() < 0.05);

    let eq = merge_eq(
        Some(&default_flat_eq()),
        &[
            EqBandUpdate {
                band: 1,
                on: Some(true),
                filter_type: Some(EqFilterType::LowCut),
                freq_hz: Some(100.0),
                gain_db: None,
                q: Some(0.71),
            },
            EqBandUpdate {
                band: 5,
                on: Some(true),
                filter_type: Some(EqFilterType::Bell),
                freq_hz: Some(3000.0),
                gain_db: Some(3.0),
                q: Some(1.4),
            },
        ],
        true,
    );
    let resp = evaluate_curve(&eq.bands, &[30.0, 1000.0, 3000.0]);
    assert!(resp[0] < -10.0, "Low cut should attenuate 30 Hz, got {}", resp[0]);
    assert!(resp[2] > 2.5, "Bell boost should lift 3 kHz, got {}", resp[2]);

    let sim = SimulatedBackend::new();
    let snap = sim.snapshot();
    let diags = diagnose_session(&snap);
    let codes: Vec<&str> = diags.iter().map(|d| d.code.as_str()).collect();
    assert!(codes.contains(&"click_on_main"));
    assert!(codes.contains(&"live_mic_silent"));
    assert!(codes.contains(&"eq_problem"));

    let acoustic = snap.tracks.iter().find(|t| t.name == "Acoustic").expect("Acoustic track");
    assert!(!diagnose_eq(acoustic.eq.as_ref(), &acoustic.name).is_empty());
}

#[test]
fn typed_action_validation_and_risk_levels() {
    // Rejects both db and by_db
    let bad = vec![json!({ "action": "set_volume", "track": "Lead Vocal", "db": -3.0, "by_db": 2.0 })];
    assert!(parse_and_validate_actions(&bad).is_err());

    // Rejects unsafe EQ boost > +9 dB
    let bad_eq = vec![json!({
        "action": "set_eq",
        "track": "Acoustic",
        "bands": [{ "band": 4, "on": true, "type": "bell", "freq_hz": 2000.0, "gain_db": 14.0, "q": 1.0 }]
    })];
    assert!(parse_and_validate_actions(&bad_eq).is_err());

    // Risk classification
    let del = Action::DeleteTrack { track: "Pads".into() };
    assert_eq!(del.risk(), RiskLevel::Destructive);
    assert!(del.is_destructive());

    let start = Action::StartSong { song: "Way Maker".into() };
    assert_eq!(start.risk(), RiskLevel::Audible);
    assert!(start.is_audible());

    let vol = Action::SetVolume { track: "Pads".into(), db: Some(-6.0), by_db: None, song: None };
    assert_eq!(vol.risk(), RiskLevel::Safe);
}

#[test]
fn native_wav_dsp_bpm_key_mixdown_and_import_part() {
    let tmp = test_tempdir("dsp");
    let created = generate_demo_song_folder(tmp.path(), "Way Maker Demo", 72.0, 6.0).expect("gen demo");
    assert_eq!(created.len(), 9);

    let song_dir = tmp.path().join("Way Maker Demo");
    let click_path = song_dir.join("01 Click.wav");
    let m = measure_file(&click_path, Some("01 Click.wav"));
    assert!(m.measured);
    assert!(!m.silent);
    assert!(!m.clipping);
    assert!(m.seconds >= 5.5);

    let (bpm, _conf) = detect_bpm_from_click(&click_path).expect("detect click bpm");
    assert!((bpm - 72.0).abs() <= 3.0, "Expected ~72 BPM, got {bpm}");

    let key_stems = vec![
        ("Bass".into(), song_dir.join("05 Bass.wav")),
        ("Keys Pad".into(), song_dir.join("06 Keys Pad.wav")),
        ("Acoustic L".into(), song_dir.join("07 Acoustic L.wav")),
        ("Acoustic R".into(), song_dir.join("08 Acoustic R.wav")),
    ];
    let kg = detect_song_key(&key_stems).expect("detect key");
    assert_eq!(kg["key"].as_str(), Some("E major"));

    let pairs = detect_stereo_pairs(&["07 Acoustic L.wav".into(), "08 Acoustic R.wav".into()]);
    assert_eq!(pairs.get("07 Acoustic L.wav"), Some(&-1));
    assert_eq!(pairs.get("08 Acoustic R.wav"), Some(&1));

    let out_wav = tmp.path().join("acoustic_stereo.wav");
    let mix_info = mixdown_stems(
        &[
            (song_dir.join("07 Acoustic L.wav"), 0.0, -1),
            (song_dir.join("08 Acoustic R.wav"), 0.0, 1),
        ],
        &out_wav,
    )
    .expect("mixdown");
    assert_eq!(mix_info["channels"], 2);
    let mix_m = measure_file(&out_wav, None);
    assert_eq!(mix_m.channels, 2);
    assert_eq!(mix_m.bits, 24);
    assert!(!mix_m.clipping);

    // Full import_part execution consolidates L/R stems into a single track clip
    let imports = Arc::new(ImportMemory::new(tmp.path().join("imports.json")));
    let mut fmap = std::collections::BTreeMap::new();
    fmap.insert("07 Acoustic L.wav".into(), song_dir.join("07 Acoustic L.wav").to_string_lossy().to_string());
    fmap.insert("08 Acoustic R.wav".into(), song_dir.join("08 Acoustic R.wav").to_string_lossy().to_string());
    imports.register("Way Maker Demo", &fmap);

    let backend: Arc<dyn SessionBackend> = Arc::new(SimulatedBackend::new());
    let folders = Arc::new(FolderMemory::new(tmp.path().join("folders.json")));
    let mixes = Arc::new(SongMixMemory::new(tmp.path().join("mixes.json")));
    let mut ex = Executor::new(
        Arc::clone(&backend),
        Some(folders),
        Some(mixes),
        Some(imports),
        tmp.path().join("Parts"),
    );
    let act = Action::ImportPart {
        part: "Acoustic".into(),
        files: vec!["07 Acoustic L.wav".into(), "08 Acoustic R.wav".into()],
        song: "Way Maker Demo".into(),
        gain_db: None,
    };
    let outcomes = run_actions(&[act], &mut ex, |_, _, _| {});
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].ok, "ImportPart failed: {}", outcomes[0].text);
    assert!(tmp.path().join("Parts/Way_Maker_Demo/Acoustic.wav").exists());

    // Analyze folder directly (allowed via NAVEMIX_ALLOWED_ROOTS or under tmp — test measure + vendor .als)
    let _ = analyze_import_folder(&song_dir.to_string_lossy());
}

#[test]
fn offline_als_pointee_invariants_and_vendor_reader() {
    let rig = RigSpec {
        tempo: 74.0,
        tracks: vec![
            TrackSpec {
                name: "Lead Vocal".into(),
                kind: TrackKind::Audio,
                input_channel: Some(1),
                output_channel: None,
                volume_db: -2.0,
                pan: 0.0,
                devices: vec!["EQ Eight".into(), "Compressor".into()],
            },
            TrackSpec {
                name: "Click".into(),
                kind: TrackKind::Audio,
                input_channel: None,
                output_channel: Some("3/4".into()),
                volume_db: -6.0,
                pan: 0.0,
                devices: vec![],
            },
        ],
    };

    let (bytes, notes) = render_als(&rig).expect("render als");
    assert_eq!(notes.len(), 3, "Expected export notes for external output & devices, got {notes:?}");
    assert!(bytes.len() > 200);
    assert_eq!(&bytes[0..2], &[0x1F, 0x8B]); // gzip magic bytes

    // Decompress & parse with roxmltree to double-check structure
    let mut gz = GzDecoder::new(&bytes[..]);
    let mut xml = String::new();
    gz.read_to_string(&mut xml).expect("gunzip");
    let doc = roxmltree::Document::parse(&xml).expect("valid xml");
    assert!(doc.root_element().has_tag_name("Ableton"));

    // Round-trip through read_vendor_als
    let tmp = test_tempdir("als");
    let als_path = tmp.path().join("sunday.als");
    std::fs::write(&als_path, &bytes).expect("write als");
    let parsed = read_vendor_als(&als_path).expect("read_vendor_als");
    assert_eq!(parsed["tempo"], json!(74.0));
    let tracks = parsed["tracks"].as_array().expect("tracks");
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0]["name"], "Lead Vocal");
    assert_eq!(tracks[1]["name"], "Click");
}

#[test]
fn x32_osc_packet_encoding_and_fader_law() {
    let pkt = encode_osc_message("/ch/01/mix/fader", &[OscArg::Float(0.75)]);
    assert_eq!(pkt.len() % 4, 0);
    assert!(pkt.starts_with(b"/ch/01/mix/fader\0"));
    assert!(pkt.windows(3).any(|w| w == b",f\0"));

    assert!((db_to_x32_fader(-70.0) - 0.0).abs() < 1e-5);
    assert!((db_to_x32_fader(-10.0) - 0.5).abs() < 1e-5);
    assert!((db_to_x32_fader(0.0) - 0.75).abs() < 1e-5);
    assert!((db_to_x32_fader(10.0) - 1.0).abs() < 1e-5);
}

#[test]
fn atomic_storage_room_folders_and_ai_settings_masking() {
    let tmp = test_tempdir("storage");

    let room = RoomMemory::new(tmp.path().join("room.json"));
    let added = room.add(&["Main PA rings at 3.2 kHz".into(), "Main PA rings at 3.2 kHz".into()]);
    assert_eq!(added.len(), 1); // deduplicated
    let room2 = RoomMemory::new(tmp.path().join("room.json"));
    assert_eq!(room2.facts().len(), 1);

    let folders = FolderMemory::new(tmp.path().join("folders.json"));
    folders.move_track("Synth Lead", Some(FolderKey::Vocals));
    folders.rename("Synth Lead", "Lead Synth");
    assert_eq!(folders.folder_for("Lead Synth"), FolderKey::Vocals);

    let store = AISettingsStore::new(tmp.path().join("ai_settings.json"));
    let mut keys = HashMap::new();
    keys.insert("OPENAI_API_KEY".into(), Some("sk-proj-1234567890abcdef".into()));
    let updated = store.update(Some("openai".into()), Some("gpt-4.1".into()), Some(keys), None);
    assert_eq!(updated.provider, "openai");
    assert_eq!(updated.model, "gpt-4.1");

    let masked = store.masked_keys_with_env(&HashMap::new());
    let openai = &masked["OPENAI_API_KEY"];
    assert!(openai.configured);
    assert_eq!(openai.source, "saved");
    assert_eq!(openai.hint, "sk-p…cdef");
    assert!(!openai.hint.contains("123456"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(tmp.path().join("ai_settings.json")).expect("meta");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn expert_mode_enforces_strict_lane_ownership_and_blocks_destructive_actions() {
    let owned = vec!["Lead Vocal".into(), "Pastor Mic".into()];

    // Allowed within lane
    let good = vec![json!({ "action": "set_volume", "track": "Lead Vocal", "db": -3.0 })];
    assert!(validate_specialist_actions(&good, &owned).is_ok());

    // Blocked: crossing into Rhythm lane
    let cross_lane = vec![json!({ "action": "set_volume", "track": "Drums", "db": -5.0 })];
    let err = validate_specialist_actions(&cross_lane, &owned).unwrap_err();
    assert!(err.to_string().contains("Lane ownership violation"));

    // Blocked: destructive action even on owned track
    let destructive = vec![json!({ "action": "delete_track", "track": "Lead Vocal" })];
    let err2 = validate_specialist_actions(&destructive, &owned).unwrap_err();
    assert!(err2.to_string().contains("not permitted"));
}

#[test]
fn subscription_cli_parsers_and_schema_compliance() {
    // Strict schema compliance required by OpenAI Codex --output-schema
    let schema = envelope_json_schema();
    assert_eq!(schema["additionalProperties"], json!(false));
    let req = schema["required"].as_array().expect("required");
    assert_eq!(req.len(), 4);

    // Claude structured_output envelope
    let claude_json = json!({
        "structured_output": {
            "thinking": "Checking click output.",
            "reply": "Moving Click to Band IEM.",
            "tool_name": "propose_changes",
            "tool_input_json": r#"{"actions":[{"action":"set_output","track":"Click","output":{"destination":"Ext. Out","channel":"3/4 (Band IEM)"}}]}"#
        },
        "usage": { "input_tokens": 120, "output_tokens": 45 }
    })
    .to_string();
    let claude_reply = ClaudeSubscriptionProvider::parse_output(&claude_json, &None).expect("claude parse");
    assert_eq!(claude_reply.stop_reason, "tool_use");
    assert_eq!(claude_reply.usage.input_tokens, 120);
    assert!(claude_reply.content.iter().any(|b| b["type"] == "tool_use" && b["name"] == "propose_changes"));

    // Codex JSONL + -o last_message file
    let codex_jsonl = "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":200,\"output_tokens\":50,\"cached_input_tokens\":30}}\n";
    let codex_last = json!({
        "thinking": null,
        "reply": "Pastor Mic monitoring turned on.",
        "tool_name": "propose_changes",
        "tool_input_json": r#"{"actions":[{"action":"set_monitoring","track":"Pastor Mic","mode":"in"}]}"#
    })
    .to_string();
    let codex_reply = ChatGPTSubscriptionProvider::parse_codex_output(codex_jsonl, Some(&codex_last), &None);
    assert_eq!(codex_reply.stop_reason, "tool_use");
    assert_eq!(codex_reply.usage.cache_read_tokens, 30);

    // Gemini stream-json
    let gemini_stream = concat!(
        "{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"{\\\"thinking\\\":null,\\\"reply\\\":\\\"Saved fact.\\\",\\\"tool_name\\\":\\\"remember\\\",\\\"tool_input_json\\\":\\\"{\\\\\\\"facts\\\\\\\":[\\\\\\\"Drummer on 5/6\\\\\\\"]}\\\"}\"}\n",
        "{\"type\":\"result\",\"stats\":{\"input_tokens\":90,\"output_tokens\":25}}\n"
    );
    let gemini_reply = GoogleSubscriptionProvider::parse_gemini_stream(gemini_stream, &None);
    assert_eq!(gemini_reply.stop_reason, "tool_use");
    assert!(gemini_reply.content.iter().any(|b| b["name"] == "remember"));
}

/// Mock provider that first promises a change without calling propose_changes, then recovers when nudged.
struct PromiseThenFixProvider {
    calls: AtomicUsize,
}

impl LlmProvider for PromiseThenFixProvider {
    fn name(&self) -> &str { "mock-nudge" }
    fn model(&self) -> &str { "mock-v1" }
    fn create<'a>(
        &'a self,
        _system: &'a str,
        _tools: &'a [Value],
        _messages: &'a [Value],
        _on_event: Option<EventCallback>,
    ) -> BoxFuture<'a, navemix::error::Result<LlmReply>> {
        let step = self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if step == 0 {
                Ok(LlmReply {
                    stop_reason: "end_turn".into(),
                    content: vec![json!({
                        "type": "text",
                        "text": "I'll turn up Lead Vocal right now — press Apply when ready!"
                    })],
                    usage: TokenUsage { input_tokens: 10, output_tokens: 10, cache_read_tokens: 0 },
                })
            } else {
                Ok(LlmReply {
                    stop_reason: "tool_use".into(),
                    content: vec![
                        json!({ "type": "text", "text": "Here is the Change Slip to raise Lead Vocal." }),
                        json!({
                            "type": "tool_use",
                            "id": "call_1",
                            "name": "propose_changes",
                            "input": { "actions": [{ "action": "set_volume", "track": "Lead Vocal", "by_db": 3.0 }] }
                        }),
                    ],
                    usage: TokenUsage { input_tokens: 15, output_tokens: 20, cache_read_tokens: 0 },
                })
            }
        })
    }
}

#[tokio::test]
async fn conversation_nudges_promise_without_proposal() {
    let tmp = test_tempdir("nudge");
    let backend: Arc<dyn SessionBackend> = Arc::new(SimulatedBackend::new());
    let mock = Arc::new(PromiseThenFixProvider { calls: AtomicUsize::new(0) });
    let app = NaveMixApp::create(Some(backend), Some(mock.clone()), Some(tmp.path()), false).await;

    let prop = app.chat("Bring up the lead vocal", None).await.expect("chat").expect("proposal created after nudge");
    assert_eq!(prop.steps.len(), 1);
    assert_eq!(mock.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn resolve_provider_respects_demo_and_env() {
    let mut env = HashMap::new();
    env.insert("HOLYSOUND_PROVIDER".into(), "unrecognized".into());
    assert!(resolve_provider(&env, &AISettings::default(), false).await.is_err());
    env.insert("NAVEMIX_PROVIDER".into(), "demo".into());
    let p = resolve_provider(&env, &AISettings::default(), false).await.expect("demo");
    assert_eq!(p.name(), "demo");
}

#[test]
fn navemix_loads_existing_room_and_prefers_new_storage_when_present() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    // Give the CLI its own home, without changing the environment of parallel tests.
    let home = test_tempdir("upgrade");
    let read_room = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_navemix"))
            .current_dir(home.path())
            .env("HOME", home.path())
            .env("NAVEMIX_PROVIDER", "demo")
            .env_remove("NAVEMIX_HOME")
            .env_remove("HOLYSOUND_HOME")
            .env_remove("NAVEMIX_URL")
            .env_remove("HOLYSOUND_URL")
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "session_state" }
        });
        writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        let state: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        state["room"][0]["text"].clone()
    };
    let legacy = home.path().join(".holysound/room.json");
    RoomMemory::new(legacy.clone()).add(&["Old booth".into()]);
    std::fs::create_dir_all(home.path().join("Music/Holy Sound/Parts")).unwrap();
    assert_eq!(read_room(), "Old booth");
    assert!(!home.path().join("Music/NaveMix/Parts").exists());
    RoomMemory::new(home.path().join(".navemix/room.json")).add(&["New booth".into()]);
    assert_eq!(read_room(), "New booth");
    assert_eq!(RoomMemory::new(legacy).facts()[0].text, "Old booth");
}

#[tokio::test]
async fn axum_http_workflow_lan_pin_and_als_export() {
    let tmp = test_tempdir("http");
    let backend: Arc<dyn SessionBackend> = Arc::new(SimulatedBackend::new());
    let provider: Arc<dyn LlmProvider> = Arc::new(DemoRuleProvider);
    let app = NaveMixApp::create(Some(backend), Some(provider), Some(tmp.path()), false).await;

    // 1. Router with LAN PIN enabled rejects unauthenticated request
    let pinned_router = create_router(Arc::clone(&app), Some("4321".into()), None);
    let unauth = pinned_router
        .clone()
        .oneshot(Request::builder().uri("/api/state").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    for header in ["X-NaveMix-Pin", "X-HolySound-Pin"] {
        let auth = pinned_router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/state")
                    .header(header, "4321")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(auth.status(), StatusCode::OK);
    }

    // 2. Open router full chat -> apply -> live cmd -> export workflow
    let router = create_router(Arc::clone(&app), None, None);

    let chat_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "message": "Move Click to Band In-Ears" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(chat_res.status(), StatusCode::OK);
    let body_bytes = axum::body::to_bytes(chat_res.into_body(), usize::MAX).await.unwrap();
    let state: Value = serde_json::from_slice(&body_bytes).unwrap();
    let prop_id = state["proposal_order"].as_array().unwrap().last().unwrap().as_str().unwrap().to_string();

    let apply_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/proposals/{prop_id}/apply"))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(apply_res.status(), StatusCode::OK);
    let snap = app.snapshot();
    assert_ne!(
        snap.tracks.iter().find(|t| t.name == "Click").unwrap().output.route_type,
        "Master"
    );

    // Direct live console command: Pastor Mic monitoring -> In
    let pastor_idx = snap.tracks.iter().find(|t| t.name == "Pastor Mic").unwrap().index;
    let live_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/live")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "cmd": "set_monitoring", "args": { "track_index": pastor_idx, "mode": "in" } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(live_res.status(), StatusCode::OK);
    assert_eq!(
        app.snapshot().tracks.iter().find(|t| t.name == "Pastor Mic").unwrap().monitoring,
        MonitorMode::In
    );

    // A drag should only transfer the full session when the fader is released.
    for preview in [true, false] {
        let body = json!({
            "cmd": "set_volume",
            "args": { "track_index": pastor_idx, "db": -8.7, "preview": preview }
        });
        let response = router.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/live")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        ).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let data: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(data["result"]["volume_db"], -8.7);
        assert_eq!(data.get("state").is_some(), !preview);
    }

    // Exportable proposal -> valid gzipped .als download
    let create_prop = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/proposals")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "say": "Add pulpit mic",
                        "actions": [{ "action": "add_track", "name": "Pulpit Mic", "input": "4" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let cp_bytes = axum::body::to_bytes(create_prop.into_body(), usize::MAX).await.unwrap();
    let cp_json: Value = serde_json::from_slice(&cp_bytes).unwrap();
    let exp_id = cp_json["proposal"]["id"].as_str().unwrap();

    let exp_res = router
        .oneshot(
            Request::builder()
                .uri(format!("/api/proposals/{exp_id}/export"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exp_res.status(), StatusCode::OK);
    assert_eq!(
        exp_res.headers()["content-disposition"],
        format!("attachment; filename=\"navemix-{exp_id}.als\"")
    );
    let als_bytes = axum::body::to_bytes(exp_res.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&als_bytes[0..2], &[0x1F, 0x8B]);
}

#[tokio::test]
async fn headless_mcp_jsonrpc_protocol() {
    let tmp = test_tempdir("mcp");
    let backend: Arc<dyn SessionBackend> = Arc::new(SimulatedBackend::new());
    let provider: Arc<dyn LlmProvider> = Arc::new(DemoRuleProvider);
    let app = NaveMixApp::create(Some(backend), Some(provider), Some(tmp.path()), false).await;
    let target = McpTarget::Local(app);

    let init = handle_rpc_request(&target, &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }))
        .await
        .expect("init reply");
    assert_eq!(init["result"]["serverInfo"]["name"], "navemix");

    let list = handle_rpc_request(&target, &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
        .await
        .expect("list reply");
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 15);

    let call = handle_rpc_request(
        &target,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "room_memory",
                "arguments": { "add": ["Youth mics are channels 7 & 8"] }
            }
        }),
    )
    .await
    .expect("tool call");
    assert!(call["result"]["content"][0]["text"].as_str().unwrap().contains("Youth mics"));

    let bad = handle_rpc_request(&target, &json!({ "jsonrpc": "2.0", "id": 4, "method": "nope/unknown" }))
        .await
        .expect("error reply");
    assert_eq!(bad["error"]["code"], -32601);
}

#[tokio::test]
async fn all_nine_sunday_eval_scenarios_pass() {
    let results = run_all_evals(false).await;
    assert_eq!(results.len(), 9);
    for r in &results {
        assert!(r.passed, "Eval failed: {} ({})", r.name, r.detail);
    }
}

#[test]
fn antigravity_cli_output_parser_handles_warning_and_structured_output() {
    let raw = concat!(
        "warning: --mode plan has no effect while slash command expansion is disabled.\n",
        r#"{"status":"SUCCESS","structured_output":{"thinking":"Checking Pastor Mic.","reply":"Turning on Pastor Mic monitoring.","tool_name":"propose_changes","tool_input_json":"{\"actions\":[{\"action\":\"set_monitoring\",\"track\":\"Pastor Mic\",\"mode\":\"in\"}]}"},"usage":{"input_tokens":512,"output_tokens":44,"cache_read_tokens":100}}"#,
        "\n"
    );
    let reply = AntigravitySubscriptionProvider::parse_antigravity_output(raw, &None).expect("parse agy");
    assert_eq!(reply.stop_reason, "tool_use");
    assert_eq!(reply.usage.input_tokens, 512);
    assert_eq!(reply.usage.cache_read_tokens, 100);
    assert!(reply.content.iter().any(|b| b["type"] == "tool_use" && b["name"] == "propose_changes"));
}

#[test]
fn church_console_protocols_yamaha_allen_heath_soundcraft_osc() {
    // Yamaha RCP (TF/QL/CL/DM3/DM7)
    assert_eq!(db_to_yamaha_rcp(0.0), 0);
    assert_eq!(db_to_yamaha_rcp(-10.0), -1000);
    assert_eq!(db_to_yamaha_rcp(-70.0), -32768);
    assert_eq!(
        format_rcp_command("MIXER:Current/InCh/Fader/Level", 0, 0, "-1000"),
        "set MIXER:Current/InCh/Fader/Level 0 0 -1000\n"
    );

    // Allen & Heath SQ / Qu / Avantis TCP MIDI NRPN & Mute
    let nrpn = encode_ah_fader_nrpn(0, 0x40, 0x02, db_to_ah_14bit(0.0));
    assert_eq!(nrpn.len(), 12);
    assert_eq!(&nrpn[0..3], &[0xB0, 0x63, 0x40]);
    assert_eq!(&nrpn[3..6], &[0xB0, 0x62, 0x02]);
    let mute_pkt = encode_ah_mute(0, 3, true);
    assert_eq!(mute_pkt, vec![0x90, 3, 0x7F, 0x80, 3, 0x00]);

    // Soundcraft Ui12/Ui16/Ui24R SETD
    assert!((db_to_soundcraft_ui(0.0) - 0.7647).abs() < 0.001);
    assert_eq!(format_soundcraft_setd("i.0.mute", "1"), "SETD^i.0.mute^1\n");

    // Behringer OSC string reply decoding
    let xinfo = encode_osc_message("/xinfo", &[OscArg::Str("192.168.1.50".into()), OscArg::Str("X32".into())]);
    let strs = decode_osc_strings(&xinfo);
    assert!(strs.iter().any(|s| s == "X32"));
}

#[tokio::test]
async fn midi_parser_learn_and_live_console_dispatch() {
    // Pure MIDI parsing across CC, Note On/Off, PitchBend, ProgramChange
    let cc = parse_midi_bytes(&[0xB0, 7, 100]).expect("cc");
    assert_eq!(cc.channel, 1);
    assert_eq!(cc.kind, MidiMsgKind::Cc);
    assert_eq!(cc.number, 7);
    assert_eq!(cc.value, 100);

    let pb = parse_midi_bytes(&[0xE2, 0x00, 0x40]).expect("pb");
    assert_eq!(pb.channel, 3);
    assert_eq!(pb.kind, MidiMsgKind::PitchBend);
    assert_eq!(pb.value, 8192);

    // End-to-end MIDI Learn + real-time dispatch mutating SimulatedBackend
    let tmp = test_tempdir("midi");
    let backend: Arc<dyn SessionBackend> = Arc::new(SimulatedBackend::new());
    let provider: Arc<dyn LlmProvider> = Arc::new(DemoRuleProvider);
    let app = NaveMixApp::create(Some(backend), Some(provider), Some(tmp.path()), false).await;

    // Arm MIDI Learn for Track 0 Mute
    app.midi.start_learn(MidiLearnRequest {
        label: "Track 1 Mute".into(),
        action: MidiTargetAction::SetMute,
        track_index: Some(0),
        scene_index: None,
    });
    // Simulate pressing Note 48 on Channel 2
    app.midi.handle_incoming_bytes(&[0x91, 48, 127]);
    let st = app.midi.status_payload();
    assert!(st["learning"].is_null());
    assert_eq!(st["mappings"][0]["number"], 48);
    assert_eq!(st["mappings"][0]["channel"], 2);

    // Now press Note 48 on Channel 2 again -> toggles Track 0 mute!
    let before_mute = app.snapshot().tracks[0].mute;
    app.midi.handle_incoming_bytes(&[0x91, 48, 127]);
    assert_eq!(app.snapshot().tracks[0].mute, !before_mute);

    // Feedback encoder check
    let map: navemix::storage::MidiMapping = serde_json::from_value(st["mappings"][0].clone()).unwrap();
    let fb = encode_midi_feedback(&map, 1.0, true);
    assert_eq!(fb, vec![0x91, 48, 0x7F]);
}

#[tokio::test]
async fn live_console_hot_swap_and_dynamic_network_pin_endpoints() {
    let tmp = test_tempdir("settings_api");
    let backend: Arc<dyn SessionBackend> = Arc::new(SimulatedBackend::new());
    let provider: Arc<dyn LlmProvider> = Arc::new(DemoRuleProvider);
    let app = NaveMixApp::create(Some(backend), Some(provider), Some(tmp.path()), false).await;
    let router = create_router(Arc::clone(&app), None, None);

    // 1. Hot-swap console to Yamaha RCP, verify active backend flips immediately, then switch back to Simulated
    let sw = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/console/config")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "backend": "yamaha_rcp", "host": "192.168.0.128", "port": 49280, "channels": 24 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sw.status(), StatusCode::OK);
    let sw_bytes = axum::body::to_bytes(sw.into_body(), usize::MAX).await.unwrap();
    let sw_json: Value = serde_json::from_slice(&sw_bytes).unwrap();
    assert_eq!(sw_json["state"]["live"]["backend"], "yamaha_rcp");
    assert_eq!(sw_json["state"]["live"]["tracks"].as_array().unwrap().len(), 24);

    // Switch back to simulated
    let sw2 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/console/config")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "backend": "simulated", "host": "127.0.0.1", "port": 0, "channels": 10 }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sw2.status(), StatusCode::OK);
    assert_eq!(app.snapshot().backend, "simulated");

    // 2. Enable LAN PIN live via /api/network/config -> immediately protects /api/state with 401!
    let pin_on = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/network/config")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "pin_enabled": true, "pin": "9876" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pin_on.status(), StatusCode::OK);

    let blocked = router
        .clone()
        .oneshot(Request::builder().uri("/api/state").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::UNAUTHORIZED);

    let allowed = router
        .oneshot(
            Request::builder()
                .uri("/api/state")
                .header("X-NaveMix-Pin", "9876")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);
}

#[test]
fn audio_input_dsp_demux_fft_ringing_and_device_classification() {
    // Normal audio source categorization across all common church & booth devices
    assert_eq!(
        classify_device_category("MacBook Pro Microphone", "built_in", "microphone", 1, true),
        "Local Mic"
    );
    assert_eq!(
        classify_device_category("Scarlett 18i20 USB", "usb", "unknown", 18, false),
        "Audio Interface"
    );
    assert_eq!(
        classify_device_category("Behringer X-USB (X32)", "usb", "unknown", 32, false),
        "Digital Mixer USB"
    );
    assert_eq!(
        classify_device_category("BlackHole 16ch", "virtual", "virtual", 16, false),
        "Virtual / Loopback"
    );
    assert_eq!(
        classify_device_category("Dante Virtual Soundcard", "network", "unknown", 64, false),
        "Network / Dante"
    );
    assert_eq!(
        classify_device_category("iPhone Microphone", "unknown", "microphone", 1, false),
        "Wireless / Continuity"
    );
    assert_eq!(
        classify_device_category("External Line-In", "line", "unknown", 2, false),
        "Line-In / Aux"
    );
    assert_eq!(
        classify_device_category("Booth Aggregate Device", "aggregate", "unknown", 10, false),
        "Aggregate Device"
    );

    // Multi-channel frame demuxing (8-channel interface)
    let frame8 = [0.1f32, 0.2, 0.4, 0.6, 0.0, 0.0, -0.5, 0.5];
    assert!((demux_frame_mono(&frame8, ChannelSelection::Mono, 1) - 0.1).abs() < 1e-6);
    assert!((demux_frame_mono(&frame8, ChannelSelection::Mono, 4) - 0.6).abs() < 1e-6);
    assert!((demux_frame_mono(&frame8, ChannelSelection::Stereo, 3) - 0.5).abs() < 1e-6);
    let (l, r) = demux_frame_stereo(&frame8, ChannelSelection::Stereo, 3);
    assert!((l - 0.4).abs() < 1e-6 && (r - 0.6).abs() < 1e-6);
    assert!(demux_frame_mono(&frame8, ChannelSelection::All, 1).abs() > 0.2);

    // Gain & dBFS mapping
    assert!((db_to_linear(0.0) - 1.0).abs() < 1e-5);
    assert!((db_to_linear(-6.0) - 0.5012).abs() < 0.01);
    assert!((linear_to_dbfs(1.0) - 0.0).abs() < 1e-4);
    assert!((dbfs_to_meter(-30.0) - 0.5).abs() < 1e-4);

    // 1024-pt FFT spectrum & narrowband feedback/ringing detection on 3200 Hz tone
    let sr = 48_000u32;
    let tone_3200: Vec<f32> = (0..1024)
        .map(|i| 0.35 * (2.0 * std::f64::consts::PI * 3200.0 * (i as f64) / (sr as f64)).sin() as f32)
        .collect();
    let (spec, ring) = analyze_spectrum_and_ringing(&tone_3200, sr);
    assert!(
        spec.high_mid > spec.sub && spec.high_mid > spec.low && spec.high_mid > 0.5,
        "Expected 3.2 kHz energy in high_mid band, got {spec:?}"
    );
    let ring_hz = ring.expect("Should detect narrow 3200 Hz ringing peak");
    assert!(
        (ring_hz - 3200.0).abs() <= 60.0,
        "Expected ringing near 3200 Hz, got {ring_hz}"
    );

    // Silence produces zero spectrum and no false ringing
    let silent = vec![0.0f32; 1024];
    let (sspec, sring) = analyze_spectrum_and_ringing(&silent, sr);
    assert_eq!(sspec.high_mid, 0.0);
    assert!(sring.is_none());
}

#[tokio::test]
async fn multi_source_audio_inputs_http_browser_ingest_routing_and_ai_notes() {
    let tmp = test_tempdir("audio_inputs");
    let backend: Arc<dyn SessionBackend> = Arc::new(SimulatedBackend::new());
    let provider: Arc<dyn LlmProvider> = Arc::new(DemoRuleProvider);
    let app = NaveMixApp::create(Some(backend), Some(provider), Some(tmp.path()), false).await;
    let router = create_router(Arc::clone(&app), None, None);

    // 1. GET /api/audio/status succeeds and reports OS audio host
    let st_resp = router
        .clone()
        .oneshot(Request::builder().uri("/api/audio/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(st_resp.status(), StatusCode::OK);
    let st_json: Value =
        serde_json::from_slice(&axum::body::to_bytes(st_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert!(st_json["host_name"].is_string());
    assert!(st_json["available_inputs"].is_array());

    // 2. Add ANY number of simultaneous audio input sources (4 sources: 2 browser mics + 2 multi-ch system slots)
    let mut ids = Vec::new();
    for (label, kind, ch_mode, ch, route) in [
        ("Sanctuary Room Mic", "browser_input", "all", 1, None),
        ("Wireless Handheld", "browser_input", "all", 1, Some("Lead Vocal")),
        ("Interface Ch 1 (Vocal)", "system_device", "mono", 1, None),
        ("Interface Ch 3/4 (Keys)", "system_device", "stereo", 3, None),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/audio/sources")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "label": label,
                            "kind": kind,
                            "device_name": label,
                            "channel_mode": ch_mode,
                            "channel": ch,
                            "enabled": kind == "browser_input",
                            "route_to_track": route,
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        ids.push(body["source"]["id"].as_str().unwrap().to_string());
    }
    assert_eq!(app.audio_inputs.settings().sources.len(), 4);

    // 3. Stream live browser audio telemetry for both active browser inputs (including clipping & ringing)
    let ingest = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/audio/browser-ingest")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "frames": [
                            {
                                "source_id": ids[0],
                                "peak": 0.42,
                                "average": 0.25,
                                "peak_dbfs": -7.5,
                                "rms_dbfs": -12.0,
                                "clipping": false,
                                "spectrum": { "sub": 0.15, "low": 0.4, "low_mid": 0.55, "high_mid": 0.72, "high": 0.3 },
                                "ringing_hz": 3150.0
                            },
                            {
                                "source_id": ids[1],
                                "peak": 0.99,
                                "average": 0.55,
                                "peak_dbfs": -0.1,
                                "rms_dbfs": -5.2,
                                "clipping": true,
                                "spectrum": { "sub": 0.1, "low": 0.35, "low_mid": 0.5, "high_mid": 0.8, "high": 0.45 },
                                "ringing_hz": null
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ingest.status(), StatusCode::OK);

    // 4. Live meters flow into LiveMetersFrame AND drive patched Lead Vocal track meter!
    let frame = app.live_meters();
    assert!(frame.fresh);
    let ai_meters = frame.audio_inputs.expect("audio_inputs in LiveMetersFrame");
    assert_eq!(ai_meters.len(), 4);
    assert!(ai_meters[0].active);
    assert_eq!(ai_meters[0].ringing_hz, Some(3150.0));
    assert!(ai_meters[1].clipping);
    let lead_meter = frame.tracks.expect("track meters")[0];
    assert!(lead_meter.peak > 0.5, "Patched Lead Vocal should receive live mic level");

    // 5. Diagnostics & AI session notes reflect live inputs, clipping, and ringing
    let state = app.state_payload();
    let diag_codes: Vec<&str> = state["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(diag_codes.contains(&"audio_input_clipping"));
    assert!(diag_codes.contains(&"feedback_ringing"));

    let notes = app.session_notes();
    assert!(notes.contains("Live Audio Inputs"));
    assert!(notes.contains("Sanctuary Room Mic"));
    assert!(notes.contains("3150 Hz"));
    assert!(notes.contains("CLIPPING"));

    // 6. One-click create-track from an audio input source adds a live monitored strip
    let create_tr = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/audio/sources/{}/create-track", ids[0]))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_tr.status(), StatusCode::OK);
    let snap = app.snapshot();
    let room_track = snap
        .tracks
        .iter()
        .find(|t| t.name == "Sanctuary Room Mic")
        .expect("Created Sanctuary Room Mic strip");
    assert_eq!(room_track.monitoring, MonitorMode::In);
    assert!(room_track.is_live_input);

    // 7. Update gain/mute & delete source, and verify atomic persistence on disk
    let upd = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/audio/sources/{}", ids[1]))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "gain_db": -6.0, "muted": true }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd.status(), StatusCode::OK);

    let del = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/audio/sources/{}/delete", ids[3]))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);

    // Reload from disk to verify atomic persistence
    let reloaded = AudioInputSettingsStore::new(tmp.path().join("audio_inputs.json")).get();
    assert_eq!(reloaded.sources.len(), 3);
    let handheld = reloaded.sources.iter().find(|s| s.id == ids[1]).unwrap();
    assert_eq!(handheld.gain_db, -6.0);
    assert!(handheld.muted);

    // 8. MCP audio_inputs tool works cleanly
    let mcp_target = McpTarget::Local(Arc::clone(&app));
    let mcp_res = handle_rpc_request(
        &mcp_target,
        &json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": { "name": "audio_inputs", "arguments": { "op": "status" } }
        }),
    )
    .await
    .expect("mcp audio_inputs");
    assert!(mcp_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Sanctuary Room Mic"));
}
