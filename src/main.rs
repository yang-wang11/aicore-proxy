use aicore_proxy::catalog::CatalogSnapshot;
use aicore_proxy::config::Config;
use aicore_proxy::context::Context;
use aicore_proxy::health::HealthMap;
use aicore_proxy::pipeline::Pipelines;
use aicore_proxy::routing::build_router;
use aicore_proxy::rr::RoundRobin;
use aicore_proxy::upstream::{build_http_client, TokenRefresher};
use arc_swap::ArcSwap;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

const EX_CONFIG: u8 = 78;

fn main() -> ExitCode {
    // Load .env if present (CWD). Errors here are non-fatal — env vars set
    // directly (Docker / K8s) will still work.
    let _ = dotenvy::dotenv();

    init_tracing();

    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            error!(error = %e, "config load failed");
            return ExitCode::from(EX_CONFIG);
        }
    };

    if cfg.api_keys.is_empty() {
        error!("API_KEYS pool is empty — refusing to start");
        return ExitCode::from(EX_CONFIG);
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let exit_code = runtime.block_on(async move { run(cfg).await });

    match exit_code {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

async fn run(cfg: Config) -> Result<(), ()> {
    let http = build_http_client(Duration::from_secs(5), cfg.request_timeout(), 64)
        .map_err(|e| error!(error = %e, "http client build failed"))?;

    let token_refresher = TokenRefresher::new(
        http.clone(),
        cfg.aicore.auth_url.clone(),
        cfg.aicore.client_id.clone(),
        cfg.aicore.client_secret.clone(),
        Duration::from_millis(cfg.token_safety_buffer_ms),
    );

    let initial_token = match token_refresher.bootstrap().await {
        Ok(t) => t,
        Err(e) => {
            error!(error = %e, "OAuth bootstrap failed — refusing to start");
            return Err(());
        }
    };
    info!("OAuth bootstrap succeeded");

    let tokens = Arc::new(ArcSwap::from_pointee(initial_token));

    // Spawn background refresher.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let refresher_handle = tokio::spawn(token_refresher.run(tokens.clone(), shutdown_rx));

    let state = Context {
        api_keys: cfg.api_keys.clone(),
        upstream: http,
        tokens,
        mapper: Arc::new(
            aicore_proxy::model_mapper::ModelMapper::from_file(&cfg.model_mapper_rules_path)
                .map_err(|e| error!(error = %e, "model mapper load failed"))?,
        ),
        catalog: Arc::new(ArcSwap::new(CatalogSnapshot::empty())),
        health: HealthMap::new(),
        rr: RoundRobin::new(),
        pipelines: Pipelines::placeholder(),
        config: Arc::new(cfg.clone()),
    };

    let app = build_router(state);

    let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port)
        .parse()
        .map_err(|e| error!(error = %e, "bad host:port"))?;
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| error!(error = %e, "bind failed"))?;
    info!(%addr, "listening");

    let serve = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal());

    if let Err(e) = serve.await {
        error!(error = %e, "server error");
        let _ = shutdown_tx.send(true);
        let _ = refresher_handle.await;
        return Err(());
    }

    let _ = shutdown_tx.send(true);
    let _ = refresher_handle.await;
    info!("shutdown complete");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.expect("ctrl_c handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => info!("SIGINT"),
        _ = terminate => info!("SIGTERM"),
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_env("LOG_LEVEL")
        .or_else(|_| EnvFilter::try_new("info"))
        .unwrap();
    let format = std::env::var("LOG_FORMAT").unwrap_or_else(|_| "pretty".into());
    if format == "json" {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
}
