//! One embedded board for the desktop window and, only on request, a tablet listener.
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use hyper::server::conn::http1;
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use navemix::{app::NaveMixApp, backends::discovery::local_lan_ips, server::create_api_router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::Mutex,
    task::{JoinHandle, JoinSet},
};
use uuid::Uuid;

struct Remote {
    port: u16,
    pin: String,
    task: JoinHandle<()>,
}

impl Drop for Remote {
    fn drop(&mut self) {
        // Dropping the task's JoinSet also closes existing SSE and keep-alive connections.
        self.task.abort();
    }
}

struct Console {
    app: Arc<NaveMixApp>,
    assets: Router,
    local: SocketAddr,
    remote: Mutex<Option<Remote>>,
}

#[derive(Deserialize)]
struct Sharing {
    sharing: bool,
}

async fn info(State(console): State<Arc<Console>>) -> Json<Value> {
    let remote = console.remote.lock().await;
    let port = remote.as_ref().map_or(console.local.port(), |r| r.port);
    let ips = if remote.is_some() {
        local_lan_ips()
    } else {
        Vec::new()
    };
    let urls: Vec<_> = ips.iter().map(|ip| format!("http://{ip}:{port}")).collect();
    Json(json!({
        "desktop": "host", "port": port, "local_url": format!("http://{}", console.local),
        "bind_host": console.local.ip(), "lan_exposed": remote.is_some(),
        "lan_ips": ips, "lan_urls": urls, "pin_enabled": remote.is_some(),
        "pin": remote.as_ref().map_or("", |r| r.pin.as_str()), "lan_command": ""
    }))
}

async fn configure(State(console): State<Arc<Console>>, Json(config): Json<Sharing>) -> Response {
    let mut remote = console.remote.lock().await;
    if !config.sharing {
        *remote = None;
    } else if remote.is_none() {
        let bind = if cfg!(test) {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        let listener = match TcpListener::bind((bind, 0)).await {
            Ok(listener) => listener,
            Err(err) => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({"error": err.to_string()})),
                )
                    .into_response();
            }
        };
        let port = listener.local_addr().expect("bound socket").port();
        let pin = format!("{:06}", Uuid::new_v4().as_u128() % 1_000_000);
        let router = remote_router(console.app.clone(), console.assets.clone(), port, &pin);
        *remote = Some(Remote {
            port,
            pin,
            task: tokio::spawn(serve_remote(listener, router)),
        });
    }
    drop(remote);
    info(State(console)).await.into_response()
}

fn remote_router(app: Arc<NaveMixApp>, assets: Router, port: u16, pin: &str) -> Router {
    let api = create_api_router(app, Some(pin.to_string()), "0.0.0.0".into(), port);
    // The tablet cannot change the host listener, read its PIN, or disable authentication.
    Router::new()
        .route(
            "/api/network/info",
            get(|| async { Json(json!({"desktop":"remote"})) }),
        )
        .route(
            "/api/network/config",
            post(|| async { StatusCode::FORBIDDEN }),
        )
        .fallback_service(api.fallback_service(assets))
        .layer(middleware::from_fn_with_state(port, check_origin))
}

async fn serve_remote(listener: TcpListener, router: Router) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            result = listener.accept() => {
                let Ok((stream, _)) = result else { break };
                let service = TowerToHyperService::new(router.clone());
                connections.spawn(async move {
                    let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
                });
            }
            _ = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

// Both views use HTTP on a numeric address. Reject unrelated web origins and hostnames.
async fn check_origin(State(port): State<u16>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !matches!(host.parse::<SocketAddr>(), Ok(addr) if addr.port() == port)
        || headers
            .get(header::ORIGIN)
            .is_some_and(|h| h != format!("http://{host}").as_str())
        || headers
            .get("sec-fetch-site")
            .is_some_and(|h| h == "cross-site")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::X_FRAME_OPTIONS,
        header::HeaderValue::from_static("DENY"),
    );
    response
}

pub fn embedded_assets(handle: tauri::AppHandle) -> Router {
    Router::new().fallback(get(move |uri: Uri| {
        let assets = handle.asset_resolver();
        async move {
            if uri.path().starts_with("/api/") {
                return StatusCode::NOT_FOUND.into_response();
            }
            match assets.get_for_scheme(uri.path().to_string(), false) {
                Some(asset) => {
                    ([(header::CONTENT_TYPE, asset.mime_type)], asset.bytes).into_response()
                }
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }))
}

pub async fn start(app: Arc<NaveMixApp>, assets: Router) -> std::io::Result<SocketAddr> {
    // Bind first and pass the actual port to the window. Never attach to a running CLI server.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let local = listener.local_addr()?;
    let api = create_api_router(app.clone(), None, local.ip().to_string(), local.port());
    let console = Arc::new(Console {
        app,
        assets: assets.clone(),
        local,
        remote: Mutex::new(None),
    });
    let router = Router::new()
        .route("/api/network/info", get(info))
        .route("/api/network/config", post(configure))
        .with_state(console)
        .fallback_service(api.fallback_service(assets))
        .layer(middleware::from_fn_with_state(local.port(), check_origin));
    tokio::spawn(async move {
        if let Err(err) = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        {
            eprintln!("Desktop listener stopped: {err}");
        }
    });
    Ok(local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use navemix::{ai::providers::DemoRuleProvider, backends::simulated::SimulatedBackend};
    use reqwest::Client;
    use std::time::Duration;

    #[tokio::test]
    async fn desktop_controls_the_lifetime_of_a_shared_mix()
    -> Result<(), Box<dyn std::error::Error>> {
        let home = tempfile::tempdir()?;
        let app = NaveMixApp::create(
            Some(Arc::new(SimulatedBackend::new())),
            Some(Arc::new(DemoRuleProvider)),
            Some(home.path()),
            false,
        )
        .await;
        let assets = Router::new().route("/", get(|| async { "board" }));
        let host = format!("http://{}", start(app, assets).await?);
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()?;
        let config = format!("{host}/api/network/config");
        let info: Value = client
            .get(format!("{host}/api/network/info"))
            .send()
            .await?
            .json()
            .await?;
        assert_eq!(info["lan_exposed"], false);
        assert_eq!(info["pin"], "");
        for header in ["origin", "host"] {
            let response = client
                .post(&config)
                .header(header, "unrelated.example")
                .json(&json!({"sharing":true}))
                .send()
                .await?;
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }

        let info: Value = client
            .post(&config)
            .json(&json!({"sharing":true}))
            .send()
            .await?
            .json()
            .await?;
        let pin = info["pin"].as_str().unwrap();
        assert_eq!(pin.len(), 6);
        let tablet = format!("http://127.0.0.1:{}", info["port"]);
        assert_eq!(client.get(&tablet).send().await?.text().await?, "board");
        let state = format!("{tablet}/api/state");
        assert_eq!(
            client.get(&state).send().await?.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(&state)
                .header("X-NaveMix-Pin", "wrong")
                .send()
                .await?
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .post(format!("{tablet}/api/network/config"))
                .header("X-NaveMix-Pin", pin)
                .json(&json!({"pin_enabled":false}))
                .send()
                .await?
                .status(),
            StatusCode::FORBIDDEN
        );
        client
            .post(format!("{tablet}/api/live"))
            .header("X-NaveMix-Pin", pin)
            .json(&json!({"cmd":"set_volume", "args":{"track_index":0,"db":-12.5}}))
            .send()
            .await?
            .error_for_status()?;
        let local_state = format!("{host}/api/state");
        let mix: Value = client.get(&local_state).send().await?.json().await?;
        assert_eq!(mix["live"]["tracks"][0]["volume_db"], -12.5);
        let mut stream = client
            .get(format!("{tablet}/api/meters?pin={pin}"))
            .send()
            .await?
            .error_for_status()?;
        assert!(stream.chunk().await?.is_some());
        let stopped: Value = client
            .post(&config)
            .json(&json!({"sharing":false}))
            .send()
            .await?
            .json()
            .await?;
        assert_eq!(stopped["lan_exposed"], false);
        assert_eq!(stopped["pin"], "");
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Ok(Some(_)) = stream.chunk().await {}
        })
        .await?;
        assert!(
            client
                .get(&state)
                .header("X-NaveMix-Pin", pin)
                .send()
                .await
                .is_err()
        );
        client.get(&local_state).send().await?.error_for_status()?;
        Ok(())
    }
}
