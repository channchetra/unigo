//! SQLite storage. UniGo embeds SQLite (WAL mode) so it has no external database
//! dependency; a single serialized connection keeps writes safe and quick.
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Serialize;
use std::path::Path;

pub struct Db {
    conn: Mutex<Connection>,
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
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> rusqlite::Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        // Lightweight forward migration for databases created before group
        // support existed.
        let has_via_group = conn
            .prepare("PRAGMA table_info(workspace_members)")?
            .query_map([], |r| r.get::<_, String>("name"))?
            .filter_map(|r| r.ok())
            .any(|name| name == "via_group_id");
        if !has_via_group {
            conn.execute_batch("ALTER TABLE workspace_members ADD COLUMN via_group_id TEXT")?;
        }
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        let mut guard = self.conn.lock();
        f(&mut guard)
    }

    pub fn tx<T>(&self, f: impl FnOnce(&mut Transaction) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        let mut guard = self.conn.lock();
        let mut tx = guard.transaction()?;
        let out = f(&mut tx)?;
        tx.commit()?;
        Ok(out)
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

    pub fn meta_set(&self, key: &str, value: &str) {
        let _ = self.with(|c| {
            c.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
        });
    }

    pub fn health(&self) -> bool {
        self.with(|c| c.query_row("SELECT 1", [], |r| r.get::<_, i64>(0)))
            .is_ok()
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
