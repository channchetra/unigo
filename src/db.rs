//! libSQL storage.
//!
//! UniGo stores everything in a libSQL database (the SQLite-compatible engine
//! from Turso). By default this is an embedded local database file so a single
//! binary has zero external dependencies; set `UNIGO_DATABASE_URL` to a remote
//! `sqld` / Turso endpoint to share one database across multiple UniGo
//! instances (HA), optionally with an embedded replica for local reads.
//!
//! All access goes through [`crate::dbapi`], a synchronous facade over the
//! async libSQL SDK: one dedicated worker thread owns the database connection
//! and operations are serialized by `op_lock`, preserving the previous
//! single-connection semantics.
use parking_lot::Mutex;
use serde::Serialize;
use std::path::PathBuf;

use crate::config::Config;
use crate::dbapi::{self, BackendConfig, Connection, OptionalExtension, Transaction};
use crate::models::{
    WorkspaceSplash, SPLASH_DEFAULT_ACCENT, SPLASH_DEFAULT_BG, SPLASH_DEFAULT_BUTTON,
    SPLASH_DEFAULT_SUBTITLE, SPLASH_DEFAULT_TITLE,
};

pub struct Db {
    client: dbapi::Client,
    op_lock: Mutex<()>,
}

/// Resolve the configured storage backend from environment configuration.
pub fn backend_from_config(config: &Config) -> BackendConfig {
    let raw = config
        .database_url
        .as_deref()
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        return BackendConfig::Local {
            path: config.data_dir.join("unigo.db"),
        };
    }
    let remote = raw.starts_with("http://")
        || raw.starts_with("https://")
        || raw.starts_with("libsql://")
        || raw.starts_with("wss://")
        || raw.starts_with("ws://");
    if remote {
        let token = config.database_auth_token.clone().unwrap_or_default();
        if let Some(path) = &config.database_replica_path {
            return BackendConfig::Replica {
                path: path.clone(),
                url: raw.to_string(),
                auth_token: token,
                sync_secs: config.database_sync_secs,
            };
        }
        return BackendConfig::Remote {
            url: raw.to_string(),
            auth_token: token,
        };
    }
    let path = raw.strip_prefix("file:").unwrap_or(raw);
    BackendConfig::Local {
        path: PathBuf::from(path),
    }
}

fn has_column(conn: &Connection, table: &str, column: &str) -> dbapi::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map((), |r| r.get::<_, String>("name"))?;
    let mut found = false;
    for name in rows {
        if name? == column {
            found = true;
        }
    }
    Ok(found)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Usage {
    pub links: i64,
    pub archived: i64,
    pub clicks: i64,
    pub domains: i64,
    pub tags: i64,
    pub folders: i64,
    pub utm_templates: i64,
    pub members: i64,
    pub leads: i64,
    pub sales: i64,
    pub sale_amount: i64,
    pub events: i64,
}

impl Db {
    /// Open the libSQL database described by `config` and apply schema
    /// migrations. Works for local, remote and embedded-replica modes.
    pub fn open(config: &Config) -> dbapi::Result<Self> {
        let backend = backend_from_config(config);
        let client = dbapi::Client::spawn(backend)?;
        let db = Db {
            client,
            op_lock: Mutex::new(()),
        };
        db.init_schema()?;
        Ok(db)
    }

    fn init_schema(&self) -> dbapi::Result<()> {
        self.with(|conn| {
            conn.execute_batch(SCHEMA)?;
            // Lightweight forward migrations for databases created by older
            // versions of UniGo.
            if !has_column(conn, "workspace_members", "via_group_id")? {
                conn.execute_batch("ALTER TABLE workspace_members ADD COLUMN via_group_id TEXT")?;
            }
            if !has_column(conn, "workspaces", "key_rule")? {
                conn.execute_batch("ALTER TABLE workspaces ADD COLUMN key_rule TEXT")?;
            }
            for (column, ddl) in [
                ("splash_enabled", "INTEGER NOT NULL DEFAULT 0"),
                ("splash_title", "TEXT"),
                ("splash_subtitle", "TEXT"),
                ("splash_button_text", "TEXT"),
                ("splash_countdown", "INTEGER NOT NULL DEFAULT 4"),
                ("splash_bg_color", "TEXT"),
                ("splash_accent_color", "TEXT"),
                ("splash_logo_url", "TEXT"),
                ("splash_right_logo_url", "TEXT"),
                ("splash_bg_image_url", "TEXT"),
            ] {
                if !has_column(conn, "workspaces", column)? {
                    conn.execute_batch(&format!("ALTER TABLE workspaces ADD COLUMN {column} {ddl}"))?;
                }
            }
            if !has_column(conn, "links", "splash_override")? {
                conn.execute_batch("ALTER TABLE links ADD COLUMN splash_override INTEGER")?;
            }
            Ok(())
        })
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut Connection) -> dbapi::Result<T>) -> dbapi::Result<T> {
        let _guard = self.op_lock.lock();
        let mut conn = dbapi::connection(self.client.clone());
        f(&mut conn)
    }

    pub fn tx<T>(&self, f: impl FnOnce(&mut Transaction) -> dbapi::Result<T>) -> dbapi::Result<T> {
        let _guard = self.op_lock.lock();
        self.client.begin()?;
        let mut tx = dbapi::transaction(self.client.clone());
        match f(&mut tx) {
            Ok(out) => {
                self.client.commit()?;
                Ok(out)
            }
            Err(e) => {
                let _ = self.client.rollback();
                Err(e)
            }
        }
    }

    pub fn meta_get(&self, key: &str) -> Option<String> {
        let key = key.to_string();
        self.with(|c| {
            c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
                .optional()
        })
        .ok()
        .flatten()
    }

    /// Atomically initialize a meta value if missing and return the stored
    /// value (safe when several HA instances start at the same time).
    pub fn meta_ensure(&self, key: &str, value: &str) -> Option<String> {
        let _ = self.with(|c| {
            c.execute(
                "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, ?2)",
                crate::dbapi::params![key, value],
            )
        });
        self.meta_get(key)
    }

    pub fn health(&self) -> bool {
        self.with(|c| c.query_row("SELECT 1", (), |r| r.get::<_, i64>(0)))
            .is_ok()
    }

    /// Storage mode label: `local`, `remote` or `replica`.
    pub fn mode(&self) -> &'static str {
        self.client.mode()
    }
}

/// Random-key generation rule configured for a workspace (empty = default).
pub fn workspace_key_rule(db: &Db, workspace_id: &str) -> Option<String> {
    db.with(|c| {
        c.query_row(
            "SELECT key_rule FROM workspaces WHERE id = ?1",
            [workspace_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
    })
    .ok()
    .flatten()
    .flatten()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

/// Per-workspace splash screen configuration with safe defaults.
pub fn workspace_splash(db: &Db, workspace_id: &str) -> WorkspaceSplash {
    let row: Option<(
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
    )> = db
        .with(|c| {
            c.query_row(
                "SELECT splash_enabled, splash_title, splash_subtitle, splash_button_text,
                        splash_countdown, splash_bg_color, splash_accent_color,
                        splash_logo_url, splash_right_logo_url, splash_bg_image_url,
                        name, logo_url
                 FROM workspaces WHERE id = ?1",
                [workspace_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                        r.get(10)?,
                        r.get(11)?,
                    ))
                },
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some((enabled, title, subtitle, button, countdown, bg, accent, logo, right_logo, bg_image, workspace_name, workspace_logo)) = row else {
        return WorkspaceSplash::default();
    };
    let clean = |v: Option<String>, fallback: &str| -> String {
        v.map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    };
    let valid_color = |v: Option<String>, fallback: &str| -> String {
        let s = clean(v, fallback);
        if crate::util::valid_hex_color(&s) { s } else { fallback.to_string() }
    };
    let opt = |v: Option<String>| -> Option<String> {
        v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    };
    WorkspaceSplash {
        enabled: enabled.unwrap_or(0) != 0,
        title: clean(title, SPLASH_DEFAULT_TITLE),
        subtitle: clean(subtitle, SPLASH_DEFAULT_SUBTITLE),
        button_text: clean(button, SPLASH_DEFAULT_BUTTON),
        countdown: countdown.unwrap_or(4).clamp(1, 30),
        bg_color: valid_color(bg, SPLASH_DEFAULT_BG),
        accent_color: valid_color(accent, SPLASH_DEFAULT_ACCENT),
        logo_url: opt(logo),
        right_logo_url: opt(right_logo),
        bg_image_url: opt(bg_image),
        workspace_name: clean(Some(workspace_name), "UniGo"),
        workspace_logo_url: opt(workspace_logo),
    }
}

/// Whether two splash overrides resolve to showing the splash for a workspace.
pub fn splash_resolved(link_override: Option<bool>, workspace: &WorkspaceSplash) -> bool {
    match link_override {
        Some(v) => v,
        None => workspace.enabled,
    }
}

pub fn workspace_usage(db: &Db, workspace_id: &str) -> Usage {
    db.with(|c| {
        let links: i64 = c.query_row(
            "SELECT COUNT(*) FROM links WHERE workspace_id = ?1 AND archived = 0",
            [workspace_id],
            |r| r.get(0),
        )?;
        let archived: i64 = c.query_row(
            "SELECT COUNT(*) FROM links WHERE workspace_id = ?1 AND archived = 1",
            [workspace_id],
            |r| r.get(0),
        )?;
        let clicks: i64 = c.query_row(
            "SELECT COALESCE(SUM(clicks), 0) FROM links WHERE workspace_id = ?1",
            [workspace_id],
            |r| r.get(0),
        )?;
        let domains: i64 = c.query_row(
            "SELECT COUNT(*) FROM domains WHERE workspace_id = ?1",
            [workspace_id],
            |r| r.get(0),
        )?;
        let tags: i64 = c.query_row(
            "SELECT COUNT(*) FROM tags WHERE workspace_id = ?1",
            [workspace_id],
            |r| r.get(0),
        )?;
        let folders: i64 = c.query_row(
            "SELECT COUNT(*) FROM folders WHERE workspace_id = ?1",
            [workspace_id],
            |r| r.get(0),
        )?;
        let utm_templates: i64 = c.query_row(
            "SELECT COUNT(*) FROM utm_templates WHERE workspace_id = ?1",
            [workspace_id],
            |r| r.get(0),
        )?;
        let members: i64 = c.query_row(
            "SELECT COUNT(*) FROM workspace_members WHERE workspace_id = ?1",
            [workspace_id],
            |r| r.get(0),
        )?;
        let (leads, sales, sale_amount): (i64, i64, i64) = c.query_row(
            "SELECT COALESCE(SUM(leads), 0), COALESCE(SUM(sales), 0), COALESCE(SUM(sale_amount), 0) FROM links WHERE workspace_id = ?1",
            [workspace_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let events: i64 = c.query_row(
            "SELECT COUNT(*) FROM clicks WHERE workspace_id = ?1",
            [workspace_id],
            |r| r.get(0),
        )?;
        Ok(Usage {
            links,
            archived,
            clicks,
            domains,
            tags,
            folders,
            utm_templates,
            members,
            leads,
            sales,
            sale_amount,
            events,
        })
    })
    .unwrap_or_default()
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  email TEXT NOT NULL UNIQUE COLLATE NOCASE,
  password_hash TEXT NOT NULL,
  avatar_url TEXT,
  default_workspace_id TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
  token_hash TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  expires_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  user_agent TEXT
);
CREATE INDEX IF NOT EXISTS idx_sessions_user ON sessions(user_id);

CREATE TABLE IF NOT EXISTS workspaces (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  slug TEXT NOT NULL UNIQUE COLLATE NOCASE,
  logo_url TEXT,
  primary_domain TEXT NOT NULL,
  key_rule TEXT,
  splash_enabled INTEGER NOT NULL DEFAULT 0,
  splash_title TEXT,
  splash_subtitle TEXT,
  splash_button_text TEXT,
  splash_countdown INTEGER NOT NULL DEFAULT 4,
  splash_bg_color TEXT,
  splash_accent_color TEXT,
  splash_logo_url TEXT,
  splash_right_logo_url TEXT,
  splash_bg_image_url TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS workspace_members (
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  role TEXT NOT NULL DEFAULT 'member',
  created_at INTEGER NOT NULL,
  via_group_id TEXT,
  PRIMARY KEY (workspace_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_members_user ON workspace_members(user_id);

CREATE TABLE IF NOT EXISTS user_groups (
  id TEXT PRIMARY KEY,
  owner_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  description TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_user_groups_owner ON user_groups(owner_user_id);

CREATE TABLE IF NOT EXISTS user_group_members (
  group_id TEXT NOT NULL REFERENCES user_groups(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (group_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_group_members_user ON user_group_members(user_id);

CREATE TABLE IF NOT EXISTS workspace_groups (
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  group_id TEXT NOT NULL REFERENCES user_groups(id) ON DELETE CASCADE,
  role TEXT NOT NULL DEFAULT 'member',
  created_at INTEGER NOT NULL,
  PRIMARY KEY (workspace_id, group_id)
);
CREATE INDEX IF NOT EXISTS idx_workspace_groups_group ON workspace_groups(group_id);

CREATE TABLE IF NOT EXISTS workspace_invites (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  code TEXT NOT NULL UNIQUE,
  email TEXT,
  role TEXT NOT NULL DEFAULT 'member',
  created_by TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER,
  accepted_at INTEGER,
  accepted_by TEXT
);
CREATE INDEX IF NOT EXISTS idx_invites_ws ON workspace_invites(workspace_id);

CREATE TABLE IF NOT EXISTS domains (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  slug TEXT NOT NULL UNIQUE COLLATE NOCASE,
  verified INTEGER NOT NULL DEFAULT 0,
  verification_token TEXT NOT NULL,
  not_found_url TEXT,
  expired_url TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_domains_ws ON domains(workspace_id);

CREATE TABLE IF NOT EXISTS folders (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  description TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE(workspace_id, name)
);

CREATE TABLE IF NOT EXISTS tags (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  color TEXT NOT NULL DEFAULT 'blue',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE(workspace_id, name)
);

CREATE TABLE IF NOT EXISTS links (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  domain TEXT NOT NULL,
  key TEXT NOT NULL,
  url TEXT NOT NULL,
  title TEXT,
  description TEXT,
  image TEXT,
  video TEXT,
  proxy INTEGER NOT NULL DEFAULT 0,
  rewrite INTEGER NOT NULL DEFAULT 0,
  archived INTEGER NOT NULL DEFAULT 0,
  expires_at INTEGER,
  expired_url TEXT,
  password_hash TEXT,
  max_clicks INTEGER,
  clicks INTEGER NOT NULL DEFAULT 0,
  leads INTEGER NOT NULL DEFAULT 0,
  sales INTEGER NOT NULL DEFAULT 0,
  sale_amount INTEGER NOT NULL DEFAULT 0,
  last_clicked_at INTEGER,
  track_conversion INTEGER NOT NULL DEFAULT 0,
  do_index INTEGER NOT NULL DEFAULT 0,
  ios TEXT,
  android TEXT,
  geo TEXT,
  utm_source TEXT,
  utm_medium TEXT,
  utm_campaign TEXT,
  utm_term TEXT,
  utm_content TEXT,
  ref_param TEXT,
  comments TEXT,
  folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
  splash_override INTEGER,
  created_by TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE(domain, key)
);
CREATE INDEX IF NOT EXISTS idx_links_ws_created ON links(workspace_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_links_ws_folder ON links(workspace_id, folder_id);
CREATE INDEX IF NOT EXISTS idx_links_domain ON links(domain);

CREATE TABLE IF NOT EXISTS link_tags (
  link_id TEXT NOT NULL REFERENCES links(id) ON DELETE CASCADE,
  tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
  PRIMARY KEY (link_id, tag_id)
);
CREATE INDEX IF NOT EXISTS idx_link_tags_tag ON link_tags(tag_id);

CREATE TABLE IF NOT EXISTS utm_templates (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  utm_source TEXT,
  utm_medium TEXT,
  utm_campaign TEXT,
  utm_term TEXT,
  utm_content TEXT,
  ref_param TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE(workspace_id, name)
);

CREATE TABLE IF NOT EXISTS clicks (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  click_id TEXT NOT NULL UNIQUE,
  workspace_id TEXT NOT NULL,
  link_id TEXT NOT NULL,
  domain TEXT NOT NULL,
  key TEXT NOT NULL,
  url TEXT,
  timestamp INTEGER NOT NULL,
  identity_hash TEXT,
  ip TEXT,
  ip_hash TEXT,
  country TEXT,
  region TEXT,
  city TEXT,
  continent TEXT,
  latitude TEXT,
  longitude TEXT,
  device TEXT,
  device_vendor TEXT,
  device_model TEXT,
  browser TEXT,
  browser_version TEXT,
  os TEXT,
  os_version TEXT,
  referer TEXT,
  referer_url TEXT,
  ua TEXT,
  bot INTEGER NOT NULL DEFAULT 0,
  qr INTEGER NOT NULL DEFAULT 0,
  trigger TEXT NOT NULL DEFAULT 'link'
);
CREATE INDEX IF NOT EXISTS idx_clicks_ws_ts ON clicks(workspace_id, timestamp);
CREATE INDEX IF NOT EXISTS idx_clicks_link_ts ON clicks(link_id, timestamp);
CREATE INDEX IF NOT EXISTS idx_clicks_country ON clicks(workspace_id, country);

CREATE TABLE IF NOT EXISTS conversions (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  link_id TEXT,
  click_id TEXT,
  event TEXT NOT NULL,
  customer_name TEXT,
  customer_email TEXT,
  customer_id TEXT,
  amount INTEGER NOT NULL DEFAULT 0,
  currency TEXT NOT NULL DEFAULT 'USD',
  country TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_conversions_ws ON conversions(workspace_id, created_at DESC);

CREATE TABLE IF NOT EXISTS tokens (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  name TEXT NOT NULL,
  hashed_key TEXT NOT NULL UNIQUE,
  partial_key TEXT NOT NULL,
  scopes TEXT NOT NULL DEFAULT 'links.read links.write domains.read domains.write analytics.read',
  expires_at INTEGER,
  last_used_at INTEGER,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS webhooks (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  url TEXT NOT NULL,
  secret TEXT NOT NULL,
  triggers TEXT NOT NULL,
  disabled_at INTEGER,
  consecutive_failures INTEGER NOT NULL DEFAULT 0,
  last_failed_at INTEGER,
  last_status INTEGER,
  last_delivery_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS webhook_deliveries (
  id TEXT PRIMARY KEY,
  webhook_id TEXT NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
  event TEXT NOT NULL,
  url TEXT NOT NULL,
  status_code INTEGER,
  success INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  duration_ms INTEGER,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_deliveries_webhook ON webhook_deliveries(webhook_id, created_at DESC);
"#;
