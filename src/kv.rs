//! Valkey integration (Valkey speaks the Redis protocol). Used for link caching,
//! click deduplication, rate limiting and the click ingestion queue.
//!
//! Valkey is optional: when `VALKEY_URL` is not set, or Valkey is unreachable,
//! every operation degrades to an in-process implementation so UniGo still runs
//! as a single lightweight binary.
use dashmap::DashMap;
use parking_lot::RwLock;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use crate::util::now_ms;

pub struct Kv {
    raw_url: Option<String>,
    client: Option<redis::Client>,
    conn: RwLock<Option<ConnectionManager>>,
    connected: AtomicBool,
    last_error: RwLock<Option<String>>,
    last_attempt_ms: AtomicI64,
    connect_lock: tokio::sync::Mutex<()>,
    // In-process fallback stores.
    memory: DashMap<String, (String, i64)>,
    counters: DashMap<String, (i64, i64)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct KvStatus {
    pub backend: &'static str,
    pub connected: bool,
    pub configured: bool,
    pub url: Option<String>,
    pub last_error: Option<String>,
}

pub fn normalize_valkey_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("valkey://") {
        format!("redis://{rest}")
    } else if let Some(rest) = url.strip_prefix("valkeys://") {
        format!("rediss://{rest}")
    } else {
        url.to_string()
    }
}

pub fn mask_url(url: &str) -> String {
    // redis://user:pass@host:6379/0 -> redis://***@host:6379/0
    if let Some(scheme_end) = url.find("://") {
        let (scheme, rest) = url.split_at(scheme_end + 3);
        if let Some(at) = rest.rfind('@') {
            return format!("{scheme}***@{}", &rest[at + 1..]);
        }
    }
    url.to_string()
}

impl Kv {
    pub async fn init(url: Option<String>) -> Arc<Self> {
        let raw_url = url.filter(|u| !u.trim().is_empty());
        let client = raw_url.as_ref().and_then(|u| {
            let normalized = normalize_valkey_url(u);
            match redis::Client::open(normalized) {
                Ok(c) => Some(c),
                Err(e) => {
                    tracing::warn!("Invalid Valkey URL: {e}");
                    None
                }
            }
        });
        let kv = Arc::new(Kv {
            raw_url,
            client,
            conn: RwLock::new(None),
            connected: AtomicBool::new(false),
            last_error: RwLock::new(None),
            last_attempt_ms: AtomicI64::new(0),
            connect_lock: tokio::sync::Mutex::new(()),
            memory: DashMap::new(),
            counters: DashMap::new(),
        });
        let _ = kv.get_conn().await;
        kv
    }

    async fn get_conn(&self) -> Option<ConnectionManager> {
        if let Some(conn) = self.conn.read().clone() {
            return Some(conn);
        }
        let client = self.client.clone()?;
        // Throttle connection attempts so a dead Valkey never slows requests.
        let now = now_ms();
        let last = self.last_attempt_ms.load(Ordering::Relaxed);
        if now - last < 5_000 {
            return None;
        }
        let _guard = self.connect_lock.lock().await;
        if let Some(conn) = self.conn.read().clone() {
            return Some(conn);
        }
        let now = now_ms();
        if now - self.last_attempt_ms.load(Ordering::Relaxed) < 5_000 {
            return None;
        }
        self.last_attempt_ms.store(now, Ordering::Relaxed);
        let cfg = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(Duration::from_millis(1500)))
            .set_response_timeout(Some(Duration::from_millis(1500)))
            .set_number_of_retries(1);
        match tokio::time::timeout(
            Duration::from_secs(3),
            ConnectionManager::new_with_config(client, cfg),
        )
        .await
        {
            Ok(Ok(mut conn)) => {
                // Verify the connection with a PING before trusting it.
                let ping: Result<String, _> =
                    redis::cmd("PING").query_async::<String>(&mut conn).await;
                match ping {
                    Ok(_) => {
                        *self.conn.write() = Some(conn);
                        self.connected.store(true, Ordering::Relaxed);
                        *self.last_error.write() = None;
                        tracing::info!("Connected to Valkey");
                        Some(self.conn.read().clone().unwrap())
                    }
                    Err(e) => {
                        self.record_error(&e);
                        None
                    }
                }
            }
            Ok(Err(e)) => {
                self.record_error(&e);
                None
            }
            Err(_) => {
                *self.last_error.write() = Some("connection timed out".into());
                None
            }
        }
    }

    fn record_error(&self, e: &redis::RedisError) {
        let msg = e.to_string();
        tracing::warn!("Valkey error (falling back to in-process store): {msg}");
        *self.last_error.write() = Some(msg);
        self.connected.store(false, Ordering::Relaxed);
        *self.conn.write() = None;
    }

    /// Spawn a background task that reconnects to Valkey whenever it is down.
    pub fn spawn_reconnect(self: &Arc<Self>) {
        if self.client.is_none() {
            return;
        }
        let kv = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(10));
            loop {
                ticker.tick().await;
                if !kv.connected.load(Ordering::Relaxed) {
                    let _ = kv.get_conn().await;
                }
                // Opportunistic cleanup of expired in-process entries.
                let now = now_ms();
                kv.memory.retain(|_, (_, exp)| *exp == 0 || *exp > now);
                kv.counters.retain(|_, (_, exp)| *exp > now);
            }
        });
    }

    pub fn status(&self) -> KvStatus {
        let connected = self.connected.load(Ordering::Relaxed);
        KvStatus {
            backend: if connected { "valkey" } else { "memory" },
            connected,
            configured: self.client.is_some(),
            url: self.raw_url.as_deref().map(mask_url),
            last_error: self.last_error.read().clone(),
        }
    }

    #[cfg(test)]
    pub fn is_valkey(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    // ───────────────────────────── string ops ─────────────────────────────

    pub async fn get(&self, key: &str) -> Option<String> {
        if let Some(mut conn) = self.get_conn().await {
            let res: Result<Option<String>, _> = redis::cmd("GET")
                .arg(key)
                .query_async::<Option<String>>(&mut conn)
                .await;
            match res {
                Ok(v) => return v,
                Err(e) => self.record_error(&e),
            }
        }
        self.mem_get(key)
    }

    pub async fn set_ex(&self, key: &str, value: &str, ttl_secs: u64) {
        if let Some(mut conn) = self.get_conn().await {
            let res: Result<(), _> = redis::cmd("SET")
                .arg(key)
                .arg(value)
                .arg("EX")
                .arg(ttl_secs.max(1))
                .query_async::<()>(&mut conn)
                .await;
            match res {
                Ok(_) => return,
                Err(e) => self.record_error(&e),
            }
        }
        self.mem_set(key, value, ttl_secs);
    }

    pub async fn del(&self, key: &str) {
        if let Some(mut conn) = self.get_conn().await {
            let res: Result<i64, _> = redis::cmd("DEL")
                .arg(key)
                .query_async::<i64>(&mut conn)
                .await;
            match res {
                Ok(_) => {
                    self.memory.remove(key);
                    return;
                }
                Err(e) => self.record_error(&e),
            }
        }
        self.memory.remove(key);
    }

    /// Atomically increment a counter, setting a TTL on first hit.
    pub async fn incr_with_ttl(&self, key: &str, ttl_secs: u64) -> i64 {
        if let Some(mut conn) = self.get_conn().await {
            let res: Result<i64, _> = redis::cmd("INCR")
                .arg(key)
                .query_async::<i64>(&mut conn)
                .await;
            match res {
                Ok(n) => {
                    if n == 1 {
                        let _: Result<i64, _> = redis::cmd("EXPIRE")
                            .arg(key)
                            .arg(ttl_secs.max(1))
                            .query_async::<i64>(&mut conn)
                            .await;
                    }
                    return n;
                }
                Err(e) => self.record_error(&e),
            }
        }
        self.mem_incr(key, ttl_secs)
    }

    /// Set a key only if it does not exist, with a TTL. Returns true if set.
    pub async fn set_nx_ex(&self, key: &str, ttl_secs: u64) -> bool {
        if let Some(mut conn) = self.get_conn().await {
            let res: Result<Option<String>, _> = redis::cmd("SET")
                .arg(key)
                .arg("1")
                .arg("NX")
                .arg("EX")
                .arg(ttl_secs.max(1))
                .query_async::<Option<String>>(&mut conn)
                .await;
            match res {
                Ok(v) => return v.is_some(),
                Err(e) => self.record_error(&e),
            }
        }
        self.mem_set_nx(key, ttl_secs)
    }

    // ───────────────────────────── queue ops ─────────────────────────────

    /// Push a click event onto the Valkey ingestion queue. Returns false when
    /// Valkey is unavailable, in which case the caller writes directly to SQLite.
    pub async fn push_queue(&self, queue: &str, value: String) -> bool {
        if let Some(mut conn) = self.get_conn().await {
            let res: Result<i64, _> = redis::cmd("RPUSH")
                .arg(queue)
                .arg(value)
                .query_async::<i64>(&mut conn)
                .await;
            match res {
                Ok(_) => return true,
                Err(e) => self.record_error(&e),
            }
        }
        false
    }

    /// Pop up to `count` items from the head of the queue. Returns an empty vec
    /// when Valkey is unavailable or the queue is empty.
    pub async fn pop_queue(&self, queue: &str, count: usize) -> Vec<String> {
        let Some(mut conn) = self.get_conn().await else {
            return Vec::new();
        };
        let res: Result<redis::Value, _> = redis::cmd("LPOP")
            .arg(queue)
            .arg(count)
            .query_async::<redis::Value>(&mut conn)
            .await;
        match res {
            Ok(redis::Value::Array(items)) => items
                .into_iter()
                .filter_map(|v| redis::from_redis_value::<String>(v).ok())
                .collect(),
            Ok(redis::Value::BulkString(bytes)) => {
                String::from_utf8(bytes).ok().into_iter().collect()
            }
            Ok(_) => Vec::new(),
            Err(e) => {
                self.record_error(&e);
                Vec::new()
            }
        }
    }

    /// Push events back onto the tail of the queue (used when a DB flush fails).
    pub async fn requeue(&self, queue: &str, values: &[String]) {
        if values.is_empty() {
            return;
        }
        if let Some(mut conn) = self.get_conn().await {
            let mut cmd = redis::cmd("RPUSH");
            cmd.arg(queue);
            for v in values {
                cmd.arg(v);
            }
            let res: Result<i64, _> = cmd.query_async::<i64>(&mut conn).await;
            match res {
                Ok(_) => return,
                Err(e) => self.record_error(&e),
            }
        }
    }

    // ───────────────────────────── in-process fallback ─────────────────────────────

    fn mem_get(&self, key: &str) -> Option<String> {
        let now = now_ms();
        if let Some(entry) = self.memory.get(key) {
            let (val, exp) = entry.value();
            if *exp == 0 || *exp > now {
                return Some(val.clone());
            }
        }
        self.memory.remove(key);
        None
    }

    fn mem_set(&self, key: &str, value: &str, ttl_secs: u64) {
        let exp = now_ms() + (ttl_secs as i64) * 1000;
        self.memory.insert(key.to_string(), (value.to_string(), exp));
    }

    fn mem_incr(&self, key: &str, ttl_secs: u64) -> i64 {
        let now = now_ms();
        let mut entry = self
            .counters
            .entry(key.to_string())
            .or_insert((0, now + (ttl_secs as i64) * 1000));
        if entry.1 <= now {
            *entry = (0, now + (ttl_secs as i64) * 1000);
        }
        entry.0 += 1;
        entry.0
    }

    fn mem_set_nx(&self, key: &str, ttl_secs: u64) -> bool {
        if self.mem_get(key).is_some() {
            return false;
        }
        self.mem_set(key, "1", ttl_secs);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn memory_fallback_works() {
        let kv = Kv::init(None).await;
        assert!(!kv.is_valkey());
        kv.set_ex("k", "v", 60).await;
        assert_eq!(kv.get("k").await.as_deref(), Some("v"));
        assert_eq!(kv.incr_with_ttl("c", 60).await, 1);
        assert_eq!(kv.incr_with_ttl("c", 60).await, 2);
        assert!(kv.set_nx_ex("nx", 60).await);
        assert!(!kv.set_nx_ex("nx", 60).await);
        assert!(!kv.push_queue("q", "x".into()).await);
        kv.del("k").await;
        assert!(kv.get("k").await.is_none());
    }

    #[test]
    fn urls_are_normalized_and_masked() {
        assert_eq!(
            normalize_valkey_url("valkey://localhost:6379"),
            "redis://localhost:6379"
        );
        assert_eq!(
            mask_url("redis://user:secret@host:6379/0"),
            "redis://***@host:6379/0"
        );
    }
}
