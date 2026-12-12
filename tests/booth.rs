use std::sync::Arc;

use axum::{Json, Router, routing::post};
use navemix::{
    ai::{
        LlmProvider,
        assistant::SYSTEM_PROMPT,
        providers::{AnthropicProvider, DemoRuleProvider, OpenAICompatProvider},
    },
    app::NaveMixApp,
    backends::simulated::SimulatedBackend,
    models::{ProposalStatus, StepStatus},
};
use serde_json::{Value, json};

async fn practice(provider: Arc<dyn LlmProvider>) -> (tempfile::TempDir, Arc<NaveMixApp>) {
    let home = tempfile::tempdir().unwrap();
    let app = NaveMixApp::create(
        Some(Arc::new(SimulatedBackend::new())),
        Some(provider),
        Some(home.path()),
        false,
    )
    .await;
    (home, app)
}

#[tokio::test]
async fn line_check_distinguishes_questions_from_operator_instructions() {
    let (_dir, app) = practice(Arc::new(DemoRuleProvider)).await;
    for (question, evidence) in [
        ("Is the drum gain too high?", "PFL"),
        ("Why is the pastor mic silent?", "monitoring Off"),
        (
            "Don't change anything, is the drum gain too high?",
            "simulates",
        ),
    ] {
        assert!(app.chat(question, None).await.unwrap().is_none());
        assert!(
            app.conversation
                .chat_entries()
                .last()
                .unwrap()
                .text
                .contains(evidence)
        );
    }
    let mute = app.chat("Mute Pastor Mic", None).await.unwrap().unwrap();
    assert_eq!(mute.actions.len(), 1);
    assert_eq!(mute.actions[0]["action"], "set_mute");
    assert_eq!(mute.actions[0]["on"], true);
    assert!(!app.snapshot().tracks[1].mute);
    app.dismiss_proposal(&mute.id).unwrap();
    assert!(app.apply_proposal(&mute.id).await.is_err());

    let baseline = app.snapshot().tracks[7].volume_db;
    let slip = app
        .chat("Bring Drums down 2 dB", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(slip.actions[0]["by_db"], -2.0);
    assert_eq!(app.snapshot().tracks[7].volume_db, baseline);
    let (a, b) = tokio::join!(app.apply_proposal(&slip.id), app.apply_proposal(&slip.id));
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(app.snapshot().tracks[7].volume_db, baseline - 2.0);
    assert!(app.dismiss_proposal(&slip.id).is_err());
    let absolute = app
        .chat("Set channel 8 to −9.5 dB", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(absolute.actions[0]["db"], -9.5);
    assert!(absolute.steps[0].text.contains("-9.5 dB"));
}

#[tokio::test]
async fn failed_steps_are_visible_and_cannot_be_replayed() {
    let (_dir, app) = practice(Arc::new(DemoRuleProvider)).await;
    let slip = app
        .create_manual_proposal(
            &[
                json!({"action":"set_volume","track":"Keys","by_db": -1}),
                json!({"action":"set_mute","track":"NonexistentXYZ","on":true}),
            ],
            Some("Review two channels"),
        )
        .unwrap();
    let result = app.apply_proposal(&slip.id).await.unwrap();
    assert_eq!(result.status, ProposalStatus::Incomplete);
    assert_eq!(result.steps[0].status, StepStatus::Done);
    assert_eq!(result.steps[1].status, StepStatus::Failed);
    assert!(app.apply_proposal(&slip.id).await.is_err());
}

#[tokio::test]
async fn providers_receive_current_context_and_only_reviewable_tools() {
    // Inspect the exact HTTP payload from each real adapter without sending booth data off-machine.
    let (sent, mut requests) = tokio::sync::mpsc::channel(4);
    let anthropic = sent.clone();
    let router = Router::new()
        .route("/v1/messages", post(move |Json(body): Json<Value>| async move {
            anthropic.send(body).await.unwrap();
            "data: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"text\",\"text\":\"Check PFL.\"}}\n\ndata: {\"type\":\"content_block_stop\"}\n\n"
        }))
        .route("/chat/completions", post(move |Json(body): Json<Value>| {
            let sent = sent.clone();
            async move {
                sent.send(body).await.unwrap();
                Json(json!({"choices":[{"message":{"content":"Check PFL."},"finish_reason":"stop"}]}))
            }
        }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    let providers: [Arc<dyn LlmProvider>; 2] = [
        Arc::new(AnthropicProvider::new("test".into(), "test".into(), url.clone()).unwrap()),
        Arc::new(
            OpenAICompatProvider::new(
                "test",
                "test".into(),
                "test".into(),
                url,
                vec![],
                None,
                true,
            )
            .unwrap(),
        ),
    ];
    for provider in providers {
        let (_dir, app) = practice(provider).await;
        app.direct_command("set_volume", &json!({"track_index":7,"db":-11.5}))
            .unwrap();
        assert!(
            app.chat("Is the drum gain too high?", None)
                .await
                .unwrap()
                .is_none()
        );
        let req = requests.recv().await.unwrap();
        let system = req["system"][0]["text"]
            .as_str()
            .unwrap_or_else(|| req["messages"][0]["content"].as_str().unwrap());
        assert_eq!(system, SYSTEM_PROMPT);
        assert!(system.contains("preamp gain"));
        assert!(!system.contains("-11.5 dB"));
        let user = req["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap();
        assert!(
            user.contains("Practice Rig")
                && user.contains("-11.5 dB")
                && user.contains("click_on_main")
        );
        assert!(user.ends_with("Is the drum gain too high?"));
        let tools: Vec<_> = req["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                t["name"]
                    .as_str()
                    .or_else(|| t["function"]["name"].as_str())
                    .unwrap()
            })
            .collect();
        assert_eq!(
            tools,
            [
                "propose_changes",
                "remember",
                "listen_to_stems",
                "listen_to_live_inputs"
            ]
        );
        assert_eq!(
            app.conversation.chat_entries().last().unwrap().text,
            "Check PFL."
        );
    }
    server.abort();
}

#[tokio::test]
async fn suggestions_expire_when_the_console_or_song_changes() {
    let (_dir, app) = practice(Arc::new(DemoRuleProvider)).await;
    let slip = app.chat("Mute Pastor Mic", None).await.unwrap().unwrap();
    app.pick_song_mix(Some("Goodness of God")).unwrap();
    assert!(app.apply_proposal(&slip.id).await.is_err());
    let next = app.chat("Mute Drums", None).await.unwrap().unwrap();
    app.set_backend(Arc::new(SimulatedBackend::new()));
    assert!(app.apply_proposal(&next.id).await.is_err());
    assert!(!app.snapshot().tracks[7].mute);
    assert!(app.chat("Move Drums down 2", None).await.unwrap().is_none());
    assert!(
        app.chat("Transpose Unknown Song up 2", None)
            .await
            .unwrap()
            .is_none()
    );
}
