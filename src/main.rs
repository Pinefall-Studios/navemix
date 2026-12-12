//! NaveMix CLI entrypoint: `serve`, `mcp`, `eval`, `demo-stems`, and `install-ableton`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use navemix::app::{NaveMixApp, build_backend};
use navemix::audio::generate_demo_song_folder;
use navemix::evals::run_all_evals;
use navemix::mcp::{McpTarget, run_mcp_stdio};
use navemix::server::serve_http;
use navemix::storage::user_home_dir;

#[derive(Parser)]
#[command(
    name = "navemix",
    version,
    about = "NaveMix — live sound console and mix assistant for church teams"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the NaveMix HTTP + SSE web console server (default)
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8765)]
        port: u16,
        /// Bind 0.0.0.0 for iPad/phone access on your church Wi-Fi
        #[arg(long)]
        lan: bool,
        /// Optional LAN PIN required from non-localhost devices
        #[arg(long)]
        pin: Option<String>,
        /// Audio backend: auto, simulated, ableton, x32, wing, xair, yamaha_rcp, ah_sq, ah_qu, ah_avantis, soundcraft_ui, osc_generic
        #[arg(long)]
        backend: Option<String>,
        /// Override AI provider (e.g. demo, antigravity-cli, claude-subscription, chatgpt-subscription, google-subscription, anthropic, openai, gemini)
        #[arg(long)]
        provider: Option<String>,
    },
    /// Run the Model Context Protocol (MCP) JSON-RPC 2.0 stdio server
    Mcp {
        /// Proxy to an already-running NaveMix HTTP server URL (e.g. http://127.0.0.1:8765)
        #[arg(long)]
        url: Option<String>,
        /// Backend for headless local MCP mode (default: simulated)
        #[arg(long, default_value = "simulated")]
        backend: String,
    },
    /// Run the 9-scenario Sunday sound-tech evaluation suite
    Eval {
        /// Use configured live AI provider instead of deterministic local Practice AI
        #[arg(long)]
        live_ai: bool,
    },
    /// Generate a realistic multi-stem worship song folder for testing stem import & DSP
    DemoStems {
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value = "Way Maker Demo")]
        song: String,
        #[arg(long, default_value_t = 72.0)]
        bpm: f64,
        #[arg(long, default_value_t = 8.0)]
        seconds: f64,
    },
    /// Install the NaveMixLink Control Surface Remote Script into Ableton Live's User Library
    InstallAbleton,
}

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    let cli = Cli::parse();
    let cmd = cli.command.unwrap_or(Commands::Serve {
        host: "127.0.0.1".into(),
        port: 8765,
        lan: false,
        pin: None,
        backend: None,
        provider: None,
    });

    match cmd {
        Commands::Serve {
            host,
            port,
            lan,
            pin,
            backend,
            provider,
        } => {
            if let Some(p) = provider {
                // Safe single-threaded pre-spawn startup configuration override
                unsafe {
                    std::env::set_var("NAVEMIX_PROVIDER", p);
                }
            }
            let bind_host = if lan { "0.0.0.0".to_string() } else { host };
            let effective_pin = pin
                .or_else(|| navemix::config_var("LAN_PIN").ok())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    if lan {
                        Some(format!(
                            "{:04}",
                            (std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.subsec_millis())
                                .unwrap_or(1234)
                                % 9000)
                                + 1000
                        ))
                    } else {
                        None
                    }
                });

            let be = backend.as_deref().map(|b| build_backend(Some(b)));
            let app = NaveMixApp::create(be, None, None, true).await;
            if let Err(e) = serve_http(app, &bind_host, port, effective_pin).await {
                eprintln!("Error: {e}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Commands::Mcp { url, backend } => {
            let remote_url = url.or_else(|| navemix::config_var("URL").ok());
            let target = if let Some(u) = remote_url.filter(|s| !s.trim().is_empty()) {
                match McpTarget::remote(&u) {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("Failed to initialize MCP HTTP client: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                let be = build_backend(Some(&backend));
                let app = NaveMixApp::create(Some(be), None, None, false).await;
                McpTarget::Local(app)
            };
            if let Err(e) = run_mcp_stdio(target).await {
                eprintln!("MCP server error: {e}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Commands::Eval { live_ai } => {
            let results = run_all_evals(live_ai).await;
            let mut passed = 0usize;
            for r in &results {
                let icon = if r.passed { "PASS" } else { "FAIL" };
                println!("[{icon}] {} — {}", r.name, r.detail);
                if r.passed {
                    passed += 1;
                }
            }
            println!("\nSummary: {passed}/{} scenarios passed.", results.len());
            if passed == results.len() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Commands::DemoStems {
            out,
            song,
            bpm,
            seconds,
        } => {
            let target_dir = out.unwrap_or_else(|| user_home_dir().join("Music").join("NaveMixDemoStems"));
            match generate_demo_song_folder(&target_dir, &song, bpm, seconds) {
                Ok(files) => {
                    println!(
                        "Generated {} demo worship stems in {}",
                        files.len(),
                        target_dir.join(&song).display()
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("Error generating demo stems: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Commands::InstallAbleton => install_ableton_script(),
    }
}

fn install_ableton_script() -> ExitCode {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("ableton_remote")
        .join("NaveMixLink");
    if !source.join("__init__.py").exists() {
        eprintln!(
            "Could not locate NaveMixLink Remote Script at {}",
            source.display()
        );
        return ExitCode::FAILURE;
    }

    let target_dir = user_home_dir()
        .join("Music")
        .join("Ableton")
        .join("User Library")
        .join("Remote Scripts");
    if let Err(e) = std::fs::create_dir_all(&target_dir) {
        eprintln!("Failed to create {}: {e}", target_dir.display());
        return ExitCode::FAILURE;
    }

    let dest = target_dir.join("NaveMixLink");
    if dest.read_link().is_ok_and(|target| target == source) {
        println!("NaveMixLink is already installed at {}", dest.display());
        return ExitCode::SUCCESS;
    }
    if dest.symlink_metadata().is_ok() {
        eprintln!("A different installation exists at {}. Move it aside before installing NaveMixLink.", dest.display());
        return ExitCode::FAILURE;
    }

    #[cfg(unix)]
    let res = std::os::unix::fs::symlink(&source, &dest);
    #[cfg(windows)]
    let res = std::os::windows::fs::symlink_dir(&source, &dest);

    match res {
        Ok(()) => {
            println!("Installed NaveMixLink Remote Script:");
            println!("  {} -> {}", dest.display(), source.display());
            println!("\nNext steps inside Ableton Live 12:");
            println!("  1. Restart Ableton Live.");
            println!("  2. Open Settings -> Link, Tempo & MIDI -> Control Surface.");
            println!("  3. Select 'NaveMixLink' in any Control Surface slot.");
            println!("  4. Start NaveMix (`navemix serve`) — it auto-connects on 127.0.0.1:9877.");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("Failed to install symlink at {}: {e}", dest.display());
            ExitCode::FAILURE
        }
    }
}
