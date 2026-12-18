mod auth;
mod config;
mod countries;
mod db;
mod geo;
mod kv;
mod models;
mod plans;
mod ratelimit;
mod services;
mod templates;
mod util;
mod web;

use std::net::SocketAddr;
use std::sync::Arc;

use crate::config::Config;
use crate::db::Db;
use crate::geo::GeoReader;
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
    let db_path = config.data_dir.join("unigo.db");
    let db = match Db::open(&db_path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Could not open database at {}: {e}", db_path.display());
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
                rusqlite::params![hash, email],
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
    let db_path = config.data_dir.join("unigo.db");
    let db = Db::open(&db_path)?;

    // App secret: explicit env var, otherwise generated once and persisted.
    let secret = match &config.app_secret {
        Some(s) => s.clone(),
        None => match db.meta_get("app_secret") {
            Some(s) => s,
            None => {
                let s = util::random_token(32);
                db.meta_set("app_secret", &s);
                s
            }
        },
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

    // Optional local GeoIP database.
    let geoip = match &config.geoip_db {
        Some(path) => match maxminddb::Reader::open_readfile(path) {
            Ok(reader) => {
                tracing::info!("Loaded GeoIP database from {}", path.display());
                Some(GeoReader(reader))
            }
            Err(e) => {
                tracing::warn!("Could not load GeoIP database {}: {e}", path.display());
                None
            }
        },
        None => None,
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
        geoip,
        resolver,
        started_at: util::now_ms(),
    });

    services::click::spawn_flusher(state.clone());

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
