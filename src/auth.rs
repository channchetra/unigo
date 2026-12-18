//! Passwords, sessions, cookies and flash messages.
use argon2::password_hash::phc::PasswordHash;
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use axum::http::HeaderMap;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::db::Db;
use crate::models::User;
use crate::util::{hmac_sha256_hex, now_ms, random_token, sha256_hex};

pub const SESSION_COOKIE: &str = "unigo_session";
pub const FLASH_COOKIE: &str = "unigo_flash";
pub const SESSION_TTL_MS: i64 = 30 * 24 * 3600 * 1000;

pub fn hash_password(password: &str) -> Result<String, String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    match PasswordHash::new(hash) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

/// Hash a per-link password so it can be verified later.
pub fn hash_link_password(password: &str) -> Result<String, String> {
    hash_password(password)
}

pub fn verify_link_password(password: &str, hash: &str) -> bool {
    verify_password(password, hash)
}

/// Deterministic cookie token proving a visitor unlocked a password-protected link.
pub fn link_pw_cookie_value(link_id: &str, password_hash: &str) -> String {
    hmac_sha256_hex(
        crate::util::process_secret(),
        format!("linkpw|{link_id}|{password_hash}"),
    )
}

pub fn parse_cookies(headers: &HeaderMap) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Some(raw) = headers.get("cookie").and_then(|v| v.to_str().ok()) else {
        return out;
    };
    for pair in raw.split(';') {
        if let Some((k, v)) = pair.split_once('=') {
            let k = k.trim();
            if !k.is_empty() {
                out.insert(k.to_string(), v.trim().to_string());
            }
        }
    }
    out
}

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    parse_cookies(headers).remove(name)
}

pub fn request_is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(',').next().unwrap_or("").trim().eq_ignore_ascii_case("https"))
        .unwrap_or(false)
}

pub fn build_cookie(
    headers: &HeaderMap,
    name: &str,
    value: &str,
    max_age_secs: i64,
    http_only: bool,
) -> String {
    let secure = if request_is_https(headers) { "; Secure" } else { "" };
    let http_only = if http_only { "; HttpOnly" } else { "" };
    format!(
        "{name}={value}; Path=/; Max-Age={max_age_secs}; SameSite=Lax{http_only}{secure}"
    )
}

pub fn create_session(db: &Db, user_id: &str, user_agent: &str) -> Option<(String, i64)> {
    let token = random_token(32);
    let token_hash = sha256_hex(token.as_bytes());
    let now = now_ms();
    let expires = now + SESSION_TTL_MS;
    let ua_short: String = user_agent.chars().take(300).collect();
    let ok = db
        .with(|c| {
            c.execute(
                "INSERT INTO sessions (token_hash, user_id, expires_at, created_at, user_agent)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                crate::dbapi::params![token_hash, user_id, expires, now, ua_short],
            )
        })
        .is_ok();
    if ok {
        Some((token, SESSION_TTL_MS / 1000))
    } else {
        None
    }
}

pub fn user_from_session(db: &Db, token: &str) -> Option<User> {
    if token.is_empty() {
        return None;
    }
    let token_hash = sha256_hex(token.as_bytes());
    let now = now_ms();
    db.with(|c| {
        c.query_row(
            "SELECT u.id, u.name, u.email, u.avatar_url, u.default_workspace_id, u.created_at
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ?1 AND s.expires_at > ?2",
            crate::dbapi::params![token_hash, now],
            User::from_row,
        )
    })
    .ok()
}

pub fn delete_session(db: &Db, token: &str) {
    let token_hash = sha256_hex(token.as_bytes());
    let _ = db.with(|c| c.execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash]));
}

// ───────────────────────────── flash messages ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Flash {
    pub kind: String,
    pub message: String,
}

pub fn flash_cookie(headers: &HeaderMap, kind: &str, message: &str) -> String {
    let flash = Flash {
        kind: kind.to_string(),
        message: message.to_string(),
    };
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&flash).unwrap_or_default());
    build_cookie(headers, FLASH_COOKIE, &encoded, 60, true)
}

pub fn decode_flash(value: &str) -> Option<Flash> {
    let bytes = URL_SAFE_NO_PAD.decode(value).ok()?;
    serde_json::from_slice::<Flash>(&bytes).ok()
}

// ───────────────────────────── misc helpers ─────────────────────────────

/// Only allow same-site relative redirect targets.
pub fn sanitize_next(next: Option<&str>) -> Option<String> {
    let n = next?.trim();
    if n.len() > 2048 || !n.starts_with('/') || n.starts_with("//") || n.contains('\\') {
        return None;
    }
    if n.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(n.to_string())
}
