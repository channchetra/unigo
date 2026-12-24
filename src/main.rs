mod auth;
mod config;
mod countries;
mod db;
mod dbapi;
mod geo;
mod geoip;
mod kv;
mod models;
mod ratelimit;
mod services;
mod templates;
mod util;
mod web;

use std::net::SocketAddr;
use std::sync::Arc;

use crate::config::Config;
use crate::db::Db;
use crate::geoip::GeoIpBlocks;
use crate::kv::Kv;
use crate::templates::build_env;
use crate::web::AppState;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "unigo=info,tower_http=warn".into()),
        )
        .with_target(false)
        .compact()
        .init();

    let args: Vec<String> = std::env::args().collect();
    let config = Config::from_env();

    if args.get(1).map(|s| s.as_str()) == Some("geoip-build") {
        let (Some(input), Some(out)) = (args.get(2), args.get(3)) else {
            eprintln!("Usage: unigo geoip-build <ipverse-country-dir> <output-file>");
            std::process::exit(1);
        };
        match geoip::build_from_ipverse_dir(std::path::Path::new(input), std::path::Path::new(out)) {
            Ok(s) => println!(
                "Built GeoIP index from {} countries: {} IPv4 + {} IPv6 prefixes, {} bytes ({} overlaps trimmed) -> {}",
                s.countries, s.ipv4_prefixes, s.ipv6_prefixes, s.bytes, s.overlaps_trimmed, out
            ),
            Err(e) => {
                eprintln!("GeoIP build failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("reset-password") {
        reset_password(&config, &args);
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("--version") {
        println!("unigo {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    if let Err(e) = run(config).await {
        eprintln!("UniGo failed to start: {e}");
        std::process::exit(1);
    }
}

fn reset_password(config: &Config, args: &[String]) {
    let _ = config;
    let Some(email) = args.get(2) else {
        eprintln!("Usage: unigo reset-password <email> <new-password>");
        std::process::exit(1);
    };
    let Some(password) = args.get(3) else {
        eprintln!("Usage: unigo reset-password <email> <new-password>");
        std::process::exit(1);
    };
    if password.len() < 8 {
        eprintln!("Password must be at least 8 characters.");
        std::process::exit(1);
    }
    let db = match Db::open(&config) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Could not open database: {e}");
            std::process::exit(1);
        }
    };
    let hash = match auth::hash_password(password) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Could not hash password: {e}");
            std::process::exit(1);
        }
    };
    let updated = db
        .with(|c| {
            c.execute(
                "UPDATE users SET password_hash = ?1 WHERE email = ?2 COLLATE NOCASE",
                crate::dbapi::params![hash, email],
            )
        })
        .unwrap_or(0);
    if updated == 0 {
        eprintln!("No user found with email {email}");
        std::process::exit(1);
    }
    // Invalidate all existing sessions for that user.
    let _ = db.with(|c| {
        c.execute(
            "DELETE FROM sessions WHERE user_id IN (SELECT id FROM users WHERE email = ?1 COLLATE NOCASE)",
            [email],
        )
    });
    println!("Password updated for {email}. Existing sessions were signed out.");
}

async fn run(config: Config) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&config.data_dir)?;
    let db = Db::open(&config)?;
    tracing::info!("Database storage: libSQL ({} mode)", db.mode());

    // App secret: explicit env var, otherwise generated once and persisted.
    // `meta_ensure` uses INSERT OR IGNORE + read-back so several HA instances
    // starting simultaneously converge on the same secret.
    let secret = match &config.app_secret {
        Some(s) => s.clone(),
        None => {
            let candidate = util::random_token(32);
            db.meta_ensure("app_secret", &candidate)
                .unwrap_or(candidate)
        }
    };
    util::set_process_secret(secret);

    // Valkey (optional).
    let kv = Kv::init(config.valkey_url.clone()).await;
    kv.spawn_reconnect();
    let kv_status = kv.status();
    if kv_status.configured {
        if kv_status.connected {
            tracing::info!(
                "Valkey connected at {}",
                kv_status.url.as_deref().unwrap_or("")
            );
        } else {
            tracing::warn!(
                "Valkey not reachable ({}); using in-process fallback",
                kv_status.last_error.as_deref().unwrap_or("unknown error")
            );
        }
    } else {
        tracing::info!("No VALKEY_URL configured; using in-process cache, rate limits and direct click inserts");
    }

    // Country geolocation from ipverse/geo-ip-blocks (compiled binary index).
    let geoip = match geoip::resolve_dataset_path(config.geoip_file.as_deref(), &config.data_dir) {
        Some((path, explicit)) => match GeoIpBlocks::load(&path) {
            Ok(reader) => {
                tracing::info!("Loaded ipverse GeoIP blocks from {} ({})", path.display(), reader);
                Some(reader)
            }
            Err(e) => {
                if explicit {
                    tracing::warn!("Could not load UNIGO_GEOIP_FILE {}: {e}", path.display());
                } else {
                    tracing::warn!("Could not load GeoIP dataset {}: {e}", path.display());
                }
                None
            }
        },
        None => {
            tracing::info!(
                "No ipverse GeoIP dataset found (expected /usr/share/unigo/geoip/ipverse.bin or <data>/geoip/ipverse.bin); country falls back to proxy headers. Build one with scripts/fetch-geoip.sh"
            );
            None
        }
    };

    let env = build_env();
    // Eagerly validate that all templates parse at startup so errors surface early.
    templates::validate(&env).map_err(std::io::Error::other)?;

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()?;

    let resolver = hickory_resolver::Resolver::builder_tokio()?.build()?;

    let state = Arc::new(AppState {
        config: config.clone(),
        db,
        kv,
        env,
        http,
        geoip: parking_lot::RwLock::new(geoip),
        resolver,
        started_at: util::now_ms(),
    });

    services::click::spawn_flusher(state.clone());
    services::maintenance::spawn_schedulers(state.clone());

    let app = web::router(state.clone());
    let listener = tokio::net::TcpListener::bind(&config.bind).await?;

    tracing::info!("UniGo is running at http://{}", config.bind);
    tracing::info!("Default short domain: {}", config.default_domain);
    tracing::info!("Data directory: {}", config.data_dir.display());

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    // Flush any queued click events before exiting.
    services::click::flush_clicks(&state).await;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("Shutting down...");
}
