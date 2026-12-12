#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod console;

use navemix::{
    ai::{LlmProvider, providers::DemoRuleProvider},
    app::NaveMixApp,
    backends::{SessionBackend, simulated::SimulatedBackend},
    storage::storage_home,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tauri::{
    AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItemBuilder, SubmenuBuilder},
    webview::NewWindowResponse,
};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

async fn start_console(handle: AppHandle) -> std::io::Result<std::net::SocketAddr> {
    let home = storage_home(None);
    std::fs::create_dir_all(&home)?;
    // A new installation opens offline, even if a CLI account is already signed in.
    // Existing installations retain their saved console, provider and session data.
    let practice =
        !home.join("console_settings.json").exists() && navemix::config_var("BACKEND").is_err();
    let demo = !home.join("ai_settings.json").exists() && navemix::config_var("PROVIDER").is_err();
    let backend = practice.then(|| Arc::new(SimulatedBackend::new()) as Arc<dyn SessionBackend>);
    let provider = demo.then(|| Arc::new(DemoRuleProvider) as Arc<dyn LlmProvider>);
    let app = NaveMixApp::create(backend, provider, None, true).await;
    console::start(app, console::embedded_assets(handle)).await
}

fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::default(app)?;
    // The system Quit action can terminate the process before CloseRequested.
    // Replace it in the macOS application menu or Windows File menu.
    if let Some(file) = menu.items()?.first().and_then(|item| item.as_submenu()) {
        if let Some(quit) = file.items()?.last() {
            file.remove(quit)?;
        }
        file.append(
            &MenuItemBuilder::with_id("quit-navemix", "Quit NaveMix")
                .accelerator("CmdOrCtrl+Q")
                .build(app)?,
        )?;
    }
    let mut mixer = SubmenuBuilder::new(app, "Mixer");
    for (id, title, shortcut) in [
        ("board", "Sound Board", "CmdOrCtrl+1"),
        ("songs", "Songs", "CmdOrCtrl+2"),
        ("room", "Room", "CmdOrCtrl+3"),
        ("snapshots", "Mix Snapshots…", "CmdOrCtrl+Shift+S"),
        ("audio", "Audio Inputs…", "CmdOrCtrl+Shift+I"),
        ("settings", "Settings…", "CmdOrCtrl+,"),
        ("guide", "Quick Guide", "F1"),
        ("fullscreen", "Toggle Full Screen", "F11"),
    ] {
        let item = MenuItemBuilder::with_id(id, title)
            .accelerator(shortcut)
            .build(app)?;
        mixer = mixer.item(&item);
    }
    menu.insert(
        &mixer.build()?,
        if cfg!(target_os = "macos") { 3 } else { 2 },
    )?;
    Ok(menu)
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let addr = tauri::async_runtime::block_on(start_console(app.handle().clone()))?;
    let url = tauri::Url::parse(&format!("http://{addr}/"))?;
    let origin = url.origin();
    WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
        .title("NaveMix")
        .inner_size(1440.0, 900.0)
        .min_inner_size(800.0, 560.0)
        .center()
        .resizable(true)
        .background_color(tauri::window::Color(13, 16, 21, 255))
        .on_navigation(move |url| url.origin() == origin)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .build()?;
    Ok(())
}

fn confirm_quit(app: &AppHandle) {
    static ASKING: AtomicBool = AtomicBool::new(false);
    if ASKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    app.dialog()
        .message("Quitting ends local monitoring and disconnects tablet controls. Playback on an external mixer or in Live may continue.")
        .title("Quit NaveMix?")
        .buttons(MessageDialogButtons::OkCancelCustom("Quit NaveMix".into(), "Keep Mixing".into()))
        .show(move |confirmed| {
            if confirmed {
                handle.exit(0);
            } else {
                ASKING.store(false, Ordering::SeqCst);
            }
        });
}

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .menu(menu)
        .on_menu_event(|app, event| {
            let Some(window) = app.get_webview_window("main") else {
                return;
            };
            match event.id().as_ref() {
                "quit-navemix" => confirm_quit(app),
                "fullscreen" => {
                    if let Ok(full) = window.is_fullscreen() {
                        let _ = window.set_fullscreen(!full);
                    }
                }
                id
                @ ("board" | "songs" | "room" | "snapshots" | "audio" | "settings" | "guide") => {
                    let _ = window.eval(format!(
                        "window.dispatchEvent(new CustomEvent('navemix-menu', {{detail:'{id}'}}))"
                    ));
                }
                _ => {}
            }
        })
        .setup(|app| {
            if let Err(err) = setup(app) {
                let handle = app.handle().clone();
                app.dialog()
                    .message(format!("Could not open the sound board.\n\n{err}"))
                    .title("NaveMix")
                    .kind(MessageDialogKind::Error)
                    .show(move |_| handle.exit(1));
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Could not initialize NaveMix");

    app.run(|handle, event| match event {
        RunEvent::WindowEvent {
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } => {
            api.prevent_close();
            confirm_quit(handle);
        }
        RunEvent::ExitRequested {
            code: None, api, ..
        } => {
            api.prevent_exit();
            confirm_quit(handle);
        }
        _ => {}
    });
}
