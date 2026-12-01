use std::sync::Arc;

use tokio::sync::watch;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use bot_atul::config::Config;
use bot_atul::engine::Engine;
use bot_atul::forge::gitea::GiteaForge;
use bot_atul::state::StateStore;
use bot_atul::telegram::{BotCommand, TelegramClient};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = match Config::load().await {
        Ok(cfg) => Arc::new(cfg),
        Err(err) => {
            error!(error = %err, "failed to load configuration");
            std::process::exit(1);
        }
    };

    let state = match StateStore::open(&config.secrets.state_db_path).await {
        Ok(store) => store,
        Err(err) => {
            error!(error = %err, "failed to open SQLite state store");
            std::process::exit(1);
        }
    };

    let forge = match GiteaForge::new(&config.forge.base_url, &config.secrets.forge_token) {
        Ok(f) => Arc::new(f),
        Err(err) => {
            error!(error = %err, "failed to initialize Forge client");
            std::process::exit(1);
        }
    };

    let telegram = match TelegramClient::new(
        &config.telegram.api_base_url,
        &config.secrets.telegram_bot_token,
    ) {
        Ok(tg) => Arc::new(tg),
        Err(err) => {
            error!(error = %err, "failed to initialize Telegram client");
            std::process::exit(1);
        }
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    if let Err(err) = telegram
        .set_my_commands(
            &[
                BotCommand {
                    command: "start",
                    description: "Open your Cockpit",
                },
                BotCommand {
                    command: "new",
                    description: "Create Forge issue (lead only)",
                },
                BotCommand {
                    command: "cancel",
                    description: "Cancel active issue draft",
                },
                BotCommand {
                    command: "help",
                    description: "Show Cockpit and commands",
                },
            ],
            &shutdown_rx,
        )
        .await
    {
        warn!(error = %err, "failed to register Telegram bot commands");
    }

    let engine = Engine {
        config: Arc::clone(&config),
        state,
        forge,
        telegram,
        shutdown: shutdown_rx,
    };

    info!(
        repos = config.repos.len(),
        routes = config.routes.len(),
        poll_interval_secs = config.forge.poll_interval_secs,
        "starting bot-atul Telegram Forum Cockpit"
    );

    engine.refresh_existing_cards().await;

    let poll_engine = engine.clone();
    let updates_engine = engine.clone();
    let digest_engine = engine.clone();

    let poll_handle = tokio::spawn(async move { poll_engine.run_poll_loop().await });
    let updates_handle = tokio::spawn(async move { updates_engine.run_updates_loop().await });
    let digest_handle = tokio::spawn(async move { digest_engine.run_digest_loop().await });

    wait_for_shutdown_signal().await;
    info!("shutdown signal received; stopping loops");
    let _ = shutdown_tx.send(true);

    let _ = tokio::join!(poll_handle, updates_handle, digest_handle);
    info!("bot-atul stopped cleanly");
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm =
            signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
