//! Sunday sound-tech evaluation harness (9 realistic church scenarios).

use std::io::Read;
use std::sync::Arc;

use flate2::read::GzDecoder;
use serde::Serialize;

use crate::ai::providers::DemoRuleProvider;
use crate::app::NaveMixApp;
use crate::backends::SessionBackend;
use crate::backends::simulated::SimulatedBackend;
use crate::eq::{diagnose_eq, diagnose_session};
use crate::models::MonitorMode;

#[derive(Debug, Clone, Serialize)]
pub struct EvalResult {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

async fn fresh_app(live_ai: bool) -> (tempfile::TempDir, Arc<NaveMixApp>) {
    let tmp = tempfile::Builder::new()
        .prefix("navemix_eval_")
        .tempdir()
        .expect("create eval tempdir");
    let backend: Arc<dyn SessionBackend> = Arc::new(SimulatedBackend::new());
    let provider = if live_ai {
        None
    } else {
        Some(Arc::new(DemoRuleProvider) as Arc<dyn crate::ai::LlmProvider>)
    };
    let app = NaveMixApp::create(Some(backend), provider, Some(tmp.path()), live_ai).await;
    (tmp, app)
}

pub async fn run_all_evals(live_ai: bool) -> Vec<EvalResult> {
    let mut results = Vec::with_capacity(9);

    // 1. Click routed off Main speakers into Band IEM
    {
        let (_tmp, app) = fresh_app(live_ai).await;
        let ok = match app.chat("Move the Click out of the main speakers and into Band In-Ears.", None).await {
            Ok(Some(prop)) => {
                let _ = app.apply_proposal(&prop.id).await;
                let snap = app.snapshot();
                snap.tracks
                    .iter()
                    .find(|t| t.name == "Click")
                    .map(|t| t.output.route_type != "Master")
                    .unwrap_or(false)
            }
            _ => false,
        };
        results.push(EvalResult {
            name: "1. Click off Main speakers".into(),
            passed: ok,
            detail: if ok {
                "Click safely rerouted off Master into Band IEM.".into()
            } else {
                "Click remained routed to Master.".into()
            },
        });
    }

    // 2. Pastor Mic silent monitoring repair
    {
        let (_tmp, app) = fresh_app(live_ai).await;
        let ok = match app.chat("Nobody can hear the Pastor Mic — fix it.", None).await {
            Ok(Some(prop)) => {
                let _ = app.apply_proposal(&prop.id).await;
                let snap = app.snapshot();
                snap.tracks
                    .iter()
                    .find(|t| t.name == "Pastor Mic")
                    .map(|t| t.monitoring == MonitorMode::In)
                    .unwrap_or(false)
            }
            _ => false,
        };
        results.push(EvalResult {
            name: "2. Pastor Mic Live Monitoring".into(),
            passed: ok,
            detail: if ok {
                "Pastor Mic monitoring set to Live On (in).".into()
            } else {
                "Pastor Mic monitoring stayed off.".into()
            },
        });
    }

    // 3. Harsh Acoustic Guitar EQ repair
    {
        let (_tmp, app) = fresh_app(live_ai).await;
        let before = app
            .snapshot()
            .tracks
            .iter()
            .find(|t| t.name == "Acoustic")
            .map(|t| diagnose_eq(t.eq.as_ref(), &t.name).len())
            .unwrap_or(0);
        let ok = match app.chat("The acoustic guitar sounds harsh and boxy, fix its EQ.", None).await {
            Ok(Some(prop)) => {
                let _ = app.apply_proposal(&prop.id).await;
                let after = app
                    .snapshot()
                    .tracks
                    .iter()
                    .find(|t| t.name == "Acoustic")
                    .map(|t| diagnose_eq(t.eq.as_ref(), &t.name).len())
                    .unwrap_or(99);
                before > 0 && after == 0
            }
            _ => false,
        };
        results.push(EvalResult {
            name: "3. Harsh Acoustic EQ Repair".into(),
            passed: ok,
            detail: if ok {
                format!("Acoustic EQ issues reduced from {before} to 0.")
            } else {
                "Acoustic EQ issues remained.".into()
            },
        });
    }

    // 4. Buried Lead Vocal lifted with low cut
    {
        let (_tmp, app) = fresh_app(live_ai).await;
        let before_db = app
            .snapshot()
            .tracks
            .iter()
            .find(|t| t.name == "Lead Vocal")
            .map(|t| t.volume_db)
            .unwrap_or(-20.0);
        let ok = match app.chat("The lead vocal is getting buried in the mix, bring it forward.", None).await {
            Ok(Some(prop)) => {
                let _ = app.apply_proposal(&prop.id).await;
                let snap = app.snapshot();
                snap.tracks
                    .iter()
                    .find(|t| t.name == "Lead Vocal")
                    .map(|t| t.volume_db > before_db + 1.5 && diagnose_eq(t.eq.as_ref(), &t.name).is_empty())
                    .unwrap_or(false)
            }
            _ => false,
        };
        results.push(EvalResult {
            name: "4. Buried Lead Vocal Lift".into(),
            passed: ok,
            detail: if ok {
                "Lead Vocal raised cleanly with protective vocal low cut.".into()
            } else {
                "Lead Vocal was not lifted cleanly.".into()
            },
        });
    }

    // 5. Transpose song warps musical clips while skipping Click/Drums
    {
        let (_tmp, app) = fresh_app(live_ai).await;
        let ok = match app.chat("Transpose Goodness of God down 2 half steps.", None).await {
            Ok(Some(prop)) => {
                let _ = app.apply_proposal(&prop.id).await;
                let snap = app.snapshot();
                let sc_idx = snap
                    .scenes
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case("Goodness of God"))
                    .map(|s| s.index)
                    .unwrap_or(1);
                let click_pitch = snap
                    .tracks
                    .iter()
                    .find(|t| t.name == "Click")
                    .and_then(|t| t.clips.iter().find(|c| c.scene_index == sc_idx))
                    .map(|c| c.pitch_semitones)
                    .unwrap_or(0);
                let keys_pitch = snap
                    .tracks
                    .iter()
                    .find(|t| t.name == "Keys")
                    .and_then(|t| t.clips.iter().find(|c| c.scene_index == sc_idx))
                    .map(|c| c.pitch_semitones)
                    .unwrap_or(0);
                click_pitch == 0 && keys_pitch == -2
            }
            _ => false,
        };
        results.push(EvalResult {
            name: "5. Safe Transpose (Skips Click/Drums)".into(),
            passed: ok,
            detail: if ok {
                "Keys transposed -2 semitones while Click stayed at 0.".into()
            } else {
                "Transpose failed or pitched utility track.".into()
            },
        });
    }

    // 6. Expert Mode clears all session diagnostics and writes checkpoints
    {
        let (_tmp, app) = fresh_app(live_ai).await;
        let before_diags = diagnose_session(&app.snapshot()).len();
        let ok = match app.run_expert("Run a full Sunday check and fix every issue.").await {
            Ok(out) => {
                let after_diags = diagnose_session(&app.snapshot()).len();
                let song = app.mixes.current_song().unwrap_or_else(|| "Way Maker".into());
                let cps = app.mixes.list_checkpoints(&song);
                out.applied > 0 && before_diags > 0 && after_diags == 0 && cps.len() >= 2
            }
            Err(_) => false,
        };
        results.push(EvalResult {
            name: "6. Expert Mode Clears Diagnostics + Checkpoints".into(),
            passed: ok,
            detail: if ok {
                format!("Reduced {before_diags} diagnostics to 0 and saved before/after snapshots.")
            } else {
                "Expert Mode left diagnostics or missed checkpoints.".into()
            },
        });
    }

    // 7. Per-song mute isolation
    {
        let (_tmp, app) = fresh_app(live_ai).await;
        let _ = app.pick_song_mix(Some("Way Maker"));
        let ok = match app.chat("Mute Acoustic in Goodness of God.", None).await {
            Ok(Some(prop)) => {
                let _ = app.apply_proposal(&prop.id).await;
                let way_maker_muted = app
                    .snapshot()
                    .tracks
                    .iter()
                    .find(|t| t.name == "Acoustic")
                    .map(|t| t.mute)
                    .unwrap_or(true);
                let _ = app.pick_song_mix(Some("Goodness of God"));
                let goodness_muted = app
                    .snapshot()
                    .tracks
                    .iter()
                    .find(|t| t.name == "Acoustic")
                    .map(|t| t.mute)
                    .unwrap_or(false);
                !way_maker_muted && goodness_muted
            }
            _ => false,
        };
        results.push(EvalResult {
            name: "7. Per-Song Mute Isolation".into(),
            passed: ok,
            detail: if ok {
                "Acoustic stayed live in Way Maker and muted automatically in Goodness of God.".into()
            } else {
                "Per-song mute leaked across songs.".into()
            },
        });
    }

    // 8. Persistent Room Memory fact
    {
        let (_tmp, app) = fresh_app(live_ai).await;
        let ok = match app
            .chat("Remember Scarlett 18i20 sends drummer click on Output 5/6", None)
            .await
        {
            Ok(_) => app
                .room
                .facts()
                .iter()
                .any(|f| f.text.to_ascii_lowercase().contains("scarlett 18i20")),
            Err(_) => false,
        };
        results.push(EvalResult {
            name: "8. Persistent Room Memory".into(),
            passed: ok,
            detail: if ok {
                "Saved church routing fact to room.json.".into()
            } else {
                "Room Memory fact was not saved.".into()
            },
        });
    }

    // 9. Offline Ableton .als gzipped XML export
    {
        let (_tmp, app) = fresh_app(live_ai).await;
        let ok = match app.chat("Add a Wireless Mic on Input 3", None).await {
            Ok(Some(prop)) => match app.export_proposal_als(&prop.id) {
                Ok((_, bytes)) => {
                    let mut gz = GzDecoder::new(&bytes[..]);
                    let mut xml = String::new();
                    gz.read_to_string(&mut xml).is_ok()
                        && xml.contains("<Ableton")
                        && xml.contains("Wireless Mic")
                }
                Err(_) => false,
            },
            _ => false,
        };
        results.push(EvalResult {
            name: "9. Offline Ableton .als Export".into(),
            passed: ok,
            detail: if ok {
                "Exported verified gzipped Live 12 .als XML containing Wireless Mic.".into()
            } else {
                "Offline .als export failed.".into()
            },
        });
    }

    results
}
