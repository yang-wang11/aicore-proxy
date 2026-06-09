use aicore_proxy::config::Config;
use aicore_proxy::context::Context;
use aicore_proxy::env_loader;
use aicore_proxy::routing::build_router;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

const EX_CONFIG: u8 = 78;

fn main() -> ExitCode {
    // Load `.env` BEFORE init_tracing so LOG_LEVEL/LOG_FORMAT from `.env`
    // actually shape the tracing subscriber. Trade-off: the loader's own
    // INFO/WARN diagnostics are dropped (no subscriber yet) — acceptable,
    // because misreading the user's LOG_LEVEL is the bigger footgun.
    //
    // See `env_loader` for the full precedence rules (shell wins over .env).
    env_loader::load_env();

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

    if cfg.log_bodies {
        tracing::warn!(
            "LOG_BODIES=on — request bodies will be emitted at debug level. \
             Credentials are redacted, but message content may be sensitive. \
             DO NOT enable this in production."
        );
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
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let config = Arc::new(cfg);

    let (state, token_refresher, catalog_refresher) =
        Context::bootstrap(config.clone(), shutdown_rx.clone())
            .await
            .map_err(|e| error!(error = %e, "context bootstrap failed"))?;

    let refresher_handle =
        tokio::spawn(token_refresher.run(state.tokens.clone(), shutdown_rx.clone()));
    let catalog_handle = tokio::spawn(catalog_refresher.run());

    let app = build_router(state);

    let addr: SocketAddr = format!("{}:{}", config.host, config.port)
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
        let _ = catalog_handle.await;
        return Err(());
    }

    let _ = shutdown_tx.send(true);
    let _ = refresher_handle.await;
    let _ = catalog_handle.await;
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
