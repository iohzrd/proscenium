mod api;
#[cfg(test)]
mod api_tests;
mod config;
mod content;
mod http;
mod ingestion;
mod media;
#[cfg(test)]
mod media_tests;
mod node;
mod operator;
#[cfg(test)]
mod peer_tests;
mod storage;
mod sync;
#[cfg(test)]
mod test_util;
mod trending;
mod web;

use clap::{Parser, Subcommand};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tracing_subscriber::fmt::writer::BoxMakeWriter;

/// Interval between two runs of `run_maintenance`.
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(3600);
/// Time an inactive registration row (its replay and downgrade floors) is kept after
/// deactivation.
const INACTIVE_REGISTRATION_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Time a resolved report is kept after the operator resolved it.
const RESOLVED_REPORT_TTL: Duration = Duration::from_secs(90 * 24 * 60 * 60);

#[derive(Parser)]
#[command(name = "proscenium-server", about = "Proscenium discovery server")]
struct Cli {
    /// Config file path
    #[arg(short, long, default_value = "config.toml")]
    config: PathBuf,

    /// Override data directory
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Override the port of server.listen_addr
    #[arg(long)]
    port: Option<u16>,

    /// Without a command the server runs.
    #[command(subcommand)]
    command: Option<Command>,
}

/// What the operator does with reports. Each command works on the database in the data
/// directory and exits; the server may be running meanwhile.
#[derive(Subcommand)]
pub enum Command {
    /// List the reports that are not resolved
    Reports {
        /// List the resolved reports too
        #[arg(long)]
        all: bool,
    },
    /// Mark reports as resolved
    Resolve {
        /// Ids of the reports, as `reports` lists them
        #[arg(required = true)]
        ids: Vec<i64>,
    },
    /// Remove a user: their registration, posts and interactions are deleted and a new
    /// registration is refused
    Ban {
        /// Public key of the user
        pubkey: protocol::Pubkey,
        /// Why, for the operator's own record
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// Accept registrations of a removed user again
    Unban {
        /// Public key of the user
        pubkey: protocol::Pubkey,
    },
    /// List the removed users
    Banned,
    /// Remove one post and keep it from being stored again
    RemovePost {
        /// Public key of the author
        author: protocol::Pubkey,
        /// Id of the post
        id: protocol::Id,
    },
}

/// Completes on SIGINT or SIGTERM.
async fn shutdown_signal() {
    let interrupt = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = interrupt => {}
        _ = terminate => {}
    }
}

/// Delete posts and interactions older than `retention_days` (if not 0), deactivate
/// registrations inactive for `registration_expiry_days` (if not 0), delete the content of
/// users who stopped being public whose deletion did not complete, delete inactive
/// registration rows older than `INACTIVE_REGISTRATION_TTL`, and delete reports resolved
/// longer than `RESOLVED_REPORT_TTL` ago.
async fn run_maintenance(
    storage: &storage::Storage,
    retention_days: u64,
    registration_expiry_days: u64,
) {
    let now = protocol::now_millis();
    let cutoff = |age_ms: u64| i64::try_from(now.saturating_sub(age_ms)).unwrap_or(i64::MAX);
    let days_ms = |days: u64| days.saturating_mul(24 * 60 * 60 * 1000);

    if retention_days > 0 {
        match storage
            .prune_older_than(cutoff(days_ms(retention_days)))
            .await
        {
            Ok((0, 0)) => {}
            Ok((posts, interactions)) => tracing::info!(
                "pruned {posts} posts and {interactions} interactions older than {retention_days} days"
            ),
            Err(e) => tracing::error!("retention pruning failed: {e}"),
        }
    }

    if registration_expiry_days > 0 {
        let now_ms = i64::try_from(now).unwrap_or(i64::MAX);
        match storage
            .expire_inactive_registrations(cutoff(days_ms(registration_expiry_days)), now_ms)
            .await
        {
            Ok(expired) if expired.is_empty() => {}
            Ok(expired) => tracing::info!(
                "deactivated {} registrations without activity for {registration_expiry_days} days",
                expired.len()
            ),
            Err(e) => tracing::error!("expiry of inactive registrations failed: {e}"),
        }
    }

    purge_pending_content(storage).await;

    let ttl_ms = u64::try_from(INACTIVE_REGISTRATION_TTL.as_millis()).unwrap_or(u64::MAX);
    match storage.prune_inactive_registrations(cutoff(ttl_ms)).await {
        Ok(0) => {}
        Ok(rows) => tracing::info!("deleted {rows} inactive registration rows"),
        Err(e) => tracing::error!("pruning of inactive registrations failed: {e}"),
    }

    let ttl_ms = u64::try_from(RESOLVED_REPORT_TTL.as_millis()).unwrap_or(u64::MAX);
    match storage.prune_resolved_reports(cutoff(ttl_ms)).await {
        Ok(0) => {}
        Ok(rows) => tracing::info!("deleted {rows} resolved reports"),
        Err(e) => tracing::error!("pruning of resolved reports failed: {e}"),
    }
}

/// Run `Storage::purge_pending_content` and log the result.
async fn purge_pending_content(storage: &storage::Storage) {
    match storage.purge_pending_content().await {
        Ok(0) => {}
        Ok(rows) => tracing::info!("deleted {rows} rows of users who stopped being public"),
        Err(e) => {
            tracing::error!("deleting the content of users who stopped being public failed: {e}")
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // The server logs to stdout. An operator command prints its result there, so its log,
    // warnings and errors only, goes to stderr.
    let (default_level, on_terminal, writer) = if cli.command.is_some() {
        let writer = BoxMakeWriter::new(std::io::stderr);
        ("warn", std::io::stderr().is_terminal(), writer)
    } else {
        let writer = BoxMakeWriter::new(std::io::stdout);
        ("info", std::io::stdout().is_terminal(), writer)
    };
    // ANSI colors only on a terminal: the journal stores escape codes as text.
    let ansi = on_terminal && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| default_level.into()),
        )
        .with_ansi(ansi)
        .with_writer(writer)
        .init();

    // The file is required: registration requests are verified against
    // `server.public_url`, which has no usable default.
    if !cli.config.exists() {
        anyhow::bail!(
            "config file {} not found; a config file that sets server.public_url is required",
            cli.config.display()
        );
    }
    let config = config::Config::load(&cli.config)
        .map_err(|e| anyhow::anyhow!("invalid config file {}: {e}", cli.config.display()))?;
    if config.server.public_url.starts_with("http://") {
        tracing::warn!(
            "server.public_url uses http: signed registration requests are sent unencrypted"
        );
    }

    let data_dir = cli
        .data_dir
        .unwrap_or_else(|| config.server.data_dir.clone());
    std::fs::create_dir_all(&data_dir)?;
    tracing::info!("data directory: {}", data_dir.display());

    let db_path = data_dir.join("server.db");
    let storage = Arc::new(
        storage::Storage::open(&db_path)
            .await?
            .with_content_limits((&config.limits).into()),
    );
    tracing::info!("database opened at {}", db_path.display());

    if let Some(command) = cli.command {
        let output = operator::run(&storage, &data_dir, command).await?;
        print!("{output}");
        return Ok(());
    }
    if config.server.contact.is_none() {
        tracing::warn!("server.contact is not set: the policy pages name no address to write to");
    }

    let node = node::Node::start(&data_dir).await?;
    tracing::info!("iroh node started");

    let media_files = if config.media.enabled {
        let files = media::MediaFiles::open(&data_dir)?;
        media::MediaWorker::new(
            node.endpoint.clone(),
            storage.clone(),
            files.clone(),
            &config.media,
        )
        .start();
        tracing::info!(
            "media: fetched and served, at most {} MiB a file, {} MiB a user, {} MiB in all",
            config.media.max_file_mb,
            config.media.max_user_mb,
            config.media.max_total_mb
        );
        Some(files)
    } else {
        tracing::info!("media: not fetched");
        None
    };

    let ingestion_mgr = ingestion::IngestionManager::new(&node, storage.clone(), &config);
    ingestion_mgr.start(config.sync.startup_sync).await;
    ingestion_mgr.start_periodic_sync(config.sync.interval_minutes);
    tracing::info!("ingestion manager started");

    trending::start_trending_task(
        storage.clone(),
        config.trending.recompute_interval_minutes,
        config.trending.window_hours,
    );
    tracing::info!("trending computation task started");

    let retention_days = config.limits.retention_days;
    let registration_expiry_days = config.limits.registration_expiry_days;
    if retention_days > 0 {
        tracing::info!("retention: {retention_days} days (pruning hourly)");
    } else {
        tracing::info!("retention: unlimited");
    }
    let maintenance_storage = storage.clone();
    tokio::spawn(async move {
        // The content of users whose deletion a stopped server did not complete.
        purge_pending_content(&maintenance_storage).await;
        loop {
            tokio::time::sleep(MAINTENANCE_INTERVAL).await;
            run_maintenance(
                &maintenance_storage,
                retention_days,
                registration_expiry_days,
            )
            .await;
        }
    });

    let listen_addr = config.listen_addr(cli.port)?;
    let max_connections = config.limits.max_connections;

    let app_state = api::AppState {
        storage,
        rate_limits: Arc::new(api::RateLimits::new(&config.limits)),
        config: Arc::new(config),
        ingestion: ingestion_mgr.clone(),
        media: media_files,
        start_time: std::time::Instant::now(),
    };

    let router = api::build_router(app_state);

    let listener = tokio::net::TcpListener::bind(&listen_addr).await?;
    tracing::info!("HTTP server listening on {listen_addr}");

    http::serve(listener, router, max_connections, shutdown_signal()).await;

    tracing::info!("shutting down");
    ingestion_mgr.shutdown().await;
    node.shutdown().await;

    Ok(())
}
