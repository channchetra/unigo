//! Runtime configuration, read from environment variables.
use std::env;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Config {
    /// Address to bind the HTTP server to (default 0.0.0.0:3000).
    pub bind: String,
    pub data_dir: PathBuf,
    /// The default short domain (host[:port]) used for links.
    pub default_domain: String,
    /// libSQL connection target. Empty/`file:` = embedded local database file;
    /// `http(s)://` / `libsql://` = remote sqld/Turso. Defaults to
    /// `{data_dir}/unigo.db`.
    pub database_url: Option<String>,
    /// Auth token for remote libSQL / Turso.
    pub database_auth_token: Option<String>,
    /// Optional path for an embedded replica of a remote libSQL database.
    /// When set together with a remote `database_url`, UniGo uses
    /// `Builder::new_remote_replica` (local reads, remote writes, periodic sync).
    pub database_replica_path: Option<PathBuf>,
    /// Embedded replica sync interval in seconds (0 = only initial sync).
    pub database_sync_secs: u64,
    /// Base URL used to fetch Google Sheets CSV exports (override for proxies/tests).
    pub google_sheets_base: String,
    /// Optional Valkey / Redis-compatible connection string.
    pub valkey_url: Option<String>,
    /// Explicit app secret. If unset a random one is generated and persisted in SQLite.
    pub app_secret: Option<String>,
    /// Optional path to a compiled ipverse GeoIP block index (ipverse.bin).
    pub geoip_file: Option<PathBuf>,
    /// Skip DNS verification for custom domains (useful for local / private setups).
    pub auto_verify_domains: bool,
    /// Public base URL override (e.g. https://app.example.com). Derived from request if unset.
    pub base_url: Option<String>,
    /// Click dedup window in seconds (0 disables dedup).
    pub click_dedup_secs: i64,
    /// Link cache TTL in seconds.
    pub link_cache_secs: u64,
    /// Close public registration (existing users & invites still work).
    pub disable_signups: bool,
}

impl Config {
    pub fn from_env() -> Self {
        let port: u16 = env::var("PORT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3000);
        let bind_host = env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0".into());
        let data_dir = env::var("UNIGO_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("./data"));
        let default_domain = env::var("UNIGO_DEFAULT_DOMAIN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("localhost:{port}"))
            .trim()
            .trim_end_matches('/')
            .to_ascii_lowercase();
        let default_domain = default_domain
            .strip_prefix("https://")
            .or_else(|| default_domain.strip_prefix("http://"))
            .unwrap_or(&default_domain)
            .to_string();
        let database_url = env::var("UNIGO_DATABASE_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let database_auth_token = env::var("UNIGO_DATABASE_AUTH_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let database_replica_path = env::var("UNIGO_DATABASE_REPLICA_PATH")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let database_sync_secs = env::var("UNIGO_DATABASE_SYNC_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30);
        let google_sheets_base = env::var("UNIGO_GOOGLE_SHEETS_BASE")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "https://docs.google.com".into());
        let valkey_url = env::var("UNIGO_VALKEY_URL")
            .ok()
            .or_else(|| env::var("VALKEY_URL").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let app_secret = env::var("UNIGO_APP_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let geoip_file = env::var("UNIGO_GEOIP_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        let auto_verify_domains = env_bool("UNIGO_AUTO_VERIFY_DOMAINS", false);
        let disable_signups = env_bool("UNIGO_DISABLE_SIGNUPS", false);
        let base_url = env::var("UNIGO_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().trim_end_matches('/').to_string());
        let click_dedup_secs = env::var("UNIGO_CLICK_DEDUP_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let link_cache_secs = env::var("UNIGO_LINK_CACHE_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300);

        Config {
            bind: format!("{bind_host}:{port}"),
            data_dir,
            default_domain,
            database_url,
            database_auth_token,
            database_replica_path,
            database_sync_secs,
            google_sheets_base,
            valkey_url,
            app_secret,
            geoip_file,
            auto_verify_domains,
            base_url,
            click_dedup_secs,
            link_cache_secs,
            disable_signups,
        }
    }
}

pub fn env_bool(key: &str, default: bool) -> bool {
    match env::var(key) {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => default,
    }
}
