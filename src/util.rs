//! Small shared helpers: ids, hashing, URL / slug validation, formatting.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Datelike, TimeZone, Utc};
use hmac::{Hmac, KeyInit, Mac};
use rand::RngExt;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const ALPHABET_UNAMBIG: &[u8] = b"23456789abcdefghijkmnpqrstuvwxyz";
pub const ALPHABET_BASE62: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

pub const RESERVED_KEYS: &[&str] = &[
    "login",
    "register",
    "logout",
    "onboarding",
    "invites",
    "api",
    "assets",
    "static",
    "health",
    "password",
    "robots.txt",
    "favicon.ico",
    "favicon.svg",
    "manifest.webmanifest",
    "sitemap.xml",
    ".well-known",
    "_root",
    "account",
    "settings",
    "workspaces",
    "dashboard",
    "admin",
    "stats",
];

pub const RESERVED_WORKSPACE_SLUGS: &[&str] = &[
    "login",
    "register",
    "logout",
    "invites",
    "api",
    "assets",
    "static",
    "health",
    "password",
    "robots.txt",
    "favicon.ico",
    "favicon.svg",
    "manifest.webmanifest",
    "sitemap.xml",
    "account",
    "settings",
    "workspaces",
    "dashboard",
    "admin",
    "new",
    "onboarding",
    "stats",
];

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn new_id(prefix: &str) -> String {
    format!("{}_{}", prefix, random_string(ALPHABET_BASE62, 20))
}

pub fn random_string(alphabet: &[u8], len: usize) -> String {
    let mut rng = rand::rng();
    (0..len)
        .map(|_| alphabet[rng.random_range(0..alphabet.len())] as char)
        .collect()
}

pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill(&mut buf[..]);
    URL_SAFE_NO_PAD.encode(buf)
}

pub fn sha256_hex(input: impl AsRef<[u8]>) -> String {
    let digest = Sha256::digest(input.as_ref());
    hex::encode(digest)
}

pub fn hmac_sha256_hex(secret: &str, data: impl AsRef<[u8]>) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key size");
    mac.update(data.as_ref());
    hex::encode(mac.finalize().into_bytes())
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Normalize a destination URL. Defaults to https:// when no scheme is given.
pub fn normalize_url(raw: &str) -> Result<String, String> {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return Err("Enter a destination URL.".into());
    }
    if s.len() > 8192 {
        return Err("That URL is too long.".into());
    }
    if !s.contains("://") && !s.starts_with("mailto:") && !s.starts_with("tel:") {
        s = format!("https://{s}");
    }
    let parsed = url::Url::parse(&s).map_err(|_| "That doesn't look like a valid URL.".to_string())?;
    match parsed.scheme() {
        "http" | "https" => {
            if parsed.host_str().is_none() {
                return Err("That doesn't look like a valid URL.".to_string());
            }
        }
        _ => return Err("Only http and https URLs are supported.".into()),
    }
    Ok(parsed.to_string())
}

/// Normalize a link backhalf. Multi-segment keys ("docs/start") are allowed.
pub fn normalize_key(raw: &str) -> Result<String, String> {
    let s = raw.trim().trim_matches('/').to_ascii_lowercase();
    if s.is_empty() {
        return Err("Enter a short link key.".into());
    }
    if s.len() > 120 {
        return Err("Key must be 120 characters or fewer.".into());
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '/'))
    {
        return Err("Key can only contain letters, numbers, dashes, underscores and slashes.".into());
    }
    if s.contains("//") {
        return Err("Key can't contain consecutive slashes.".into());
    }
    for seg in s.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("Key contains an invalid path segment.".into());
        }
    }
    if s.starts_with('_') {
        return Err("Keys can't start with an underscore.".into());
    }
    if !s.contains('/') && RESERVED_KEYS.contains(&s.as_str()) {
        return Err(format!("\"{s}\" is a reserved word. Try another key."));
    }
    Ok(s)
}

pub fn random_key() -> String {
    random_string(ALPHABET_UNAMBIG, 7)
}

pub fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "workspace".to_string()
    } else {
        out
    }
}

/// Validate an explicitly chosen workspace slug.
pub fn normalize_workspace_slug(raw: &str) -> Result<String, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.len() < 2 || s.len() > 48 {
        return Err("Workspace slug must be 2-48 characters.".into());
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("Workspace slug can only contain lowercase letters, numbers and dashes.".into());
    }
    if s.starts_with('-') || s.ends_with('-') || s.contains("--") {
        return Err("Workspace slug can't start or end with a dash.".into());
    }
    if RESERVED_WORKSPACE_SLUGS.contains(&s.as_str()) {
        return Err(format!("\"{s}\" is a reserved word. Try another slug."));
    }
    Ok(s)
}

pub fn valid_email(email: &str) -> bool {
    let e = email.trim();
    if e.len() < 5 || e.len() > 254 || e.contains(' ') || e.contains('\n') {
        return false;
    }
    let mut parts = e.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
}

pub fn host_without_port(host: &str) -> String {
    // Keep IPv6 literals intact.
    if host.starts_with('[') {
        if let Some(end) = host.find(']') {
            return host[..=end].to_string();
        }
    }
    match host.rsplit_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) && !h.is_empty() => h.to_string(),
        _ => host.to_string(),
    }
}

// ───────────────────────────── date / time formatting ─────────────────────────────

pub fn dt_utc(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_else(Utc::now)
}

pub fn fmt_date(ms: i64) -> String {
    dt_utc(ms).format("%b %-d, %Y").to_string()
}

pub fn fmt_datetime(ms: i64) -> String {
    dt_utc(ms).format("%b %-d, %Y, %H:%M UTC").to_string()
}

pub fn fmt_timeago(ms: i64) -> String {
    let now = now_ms();
    let diff = now - ms;
    if diff < 0 {
        return "just now".into();
    }
    let mins = diff / 60_000;
    if mins < 1 {
        return "just now".into();
    }
    if mins < 60 {
        return format!("{}m ago", mins);
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{}h ago", hours);
    }
    let days = hours / 24;
    if days < 30 {
        return format!("{}d ago", days);
    }
    fmt_date(ms)
}

pub fn datetime_local_input(ms: i64) -> String {
    dt_utc(ms).format("%Y-%m-%dT%H:%M").to_string()
}

pub fn date_input(ms: i64) -> String {
    dt_utc(ms).format("%Y-%m-%d").to_string()
}

/// Parse a date string (YYYY-MM-DD) to UTC midnight millis.
pub fn parse_date_input(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let naive = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    Some(naive.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis())
}

pub fn start_of_utc_day(ms: i64) -> i64 {
    let d = dt_utc(ms).date_naive();
    d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis()
}

pub fn start_of_utc_month(ms: i64) -> i64 {
    let d = dt_utc(ms);
    Utc.with_ymd_and_hms(d.year(), d.month(), 1, 0, 0, 0)
        .single()
        .map(|x| x.timestamp_millis())
        .unwrap_or(ms)
}

pub fn add_months_utc(ms: i64, months: i32) -> i64 {
    let d = dt_utc(ms);
    let total = d.year() * 12 + (d.month() as i32 - 1) + months;
    let year = total.div_euclid(12);
    let month = total.rem_euclid(12) as u32 + 1;
    Utc.with_ymd_and_hms(year, month, 1, 0, 0, 0)
        .single()
        .map(|x| x.timestamp_millis())
        .unwrap_or(ms)
}

/// Format large numbers with thousands separators.
pub fn fmt_num(n: i64) -> String {
    let neg = n < 0;
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

pub fn fmt_compact(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn initials(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [] => "U".into(),
        [one] => one.chars().take(1).collect::<String>().to_uppercase(),
        [first, .., last] => {
            let a = first.chars().next().unwrap_or('U');
            let b = last.chars().next().unwrap_or('U');
            format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase())
        }
    }
}

/// Resolve a possibly relative URL against a base URL.
pub fn resolve_url(base: &str, maybe_relative: &str) -> Option<String> {
    let b = url::Url::parse(base).ok()?;
    let joined = b.join(maybe_relative.trim()).ok()?;
    match joined.scheme() {
        "http" | "https" => Some(joined.to_string()),
        _ => None,
    }
}

/// Escape text for embedding inside an HTML attribute or tag.
pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

static SECRET_CACHE: OnceLock<String> = OnceLock::new();

pub fn set_process_secret(secret: String) {
    let _ = SECRET_CACHE.set(secret);
}

pub fn process_secret() -> &'static str {
    SECRET_CACHE.get().map(|s| s.as_str()).unwrap_or("unigo-dev-secret")
}

pub fn percent_decode(input: &str) -> String {
    percent_encoding::percent_decode_str(input)
        .decode_utf8_lossy()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_normalized() {
        assert_eq!(
            normalize_url("example.com/a").unwrap(),
            "https://example.com/a"
        );
        assert_eq!(
            normalize_url("http://example.com").unwrap(),
            "http://example.com/"
        );
        assert!(normalize_url("javascript:alert(1)").is_err());
        assert!(normalize_url("").is_err());
    }

    #[test]
    fn keys_are_validated() {
        assert_eq!(normalize_key(" My-Link ").unwrap(), "my-link");
        assert_eq!(normalize_key("/docs/Start/").unwrap(), "docs/start");
        assert!(normalize_key("api").is_err());
        assert!(normalize_key("a//b").is_err());
        assert!(normalize_key("bad key").is_err());
        assert!(normalize_key("_root").is_err());
    }

    #[test]
    fn numbers_format() {
        assert_eq!(fmt_num(1234567), "1,234,567");
        assert_eq!(fmt_num(12), "12");
        assert_eq!(fmt_compact(12500), "12.5K");
    }
}
