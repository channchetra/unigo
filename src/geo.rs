//! Client geolocation, user-agent parsing and bot detection for click analytics.
use axum::http::HeaderMap;
use serde::Serialize;
use std::net::{IpAddr, SocketAddr};

use crate::util::sha256_hex;

pub struct GeoReader(pub maxminddb::Reader<Vec<u8>>);

#[derive(Debug, Clone, Serialize, Default)]
pub struct GeoInfo {
    pub ip: String,
    pub country: String,
    pub region: String,
    pub city: String,
    pub continent: String,
    pub latitude: String,
    pub longitude: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UaInfo {
    pub device: String,
    pub device_vendor: String,
    pub device_model: String,
    pub browser: String,
    pub browser_version: String,
    pub os: String,
    pub os_version: String,
    pub is_bot: bool,
}

const EU_COUNTRIES: &[&str] = &[
    "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT", "LV",
    "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE",
];

pub fn is_eu_country(code: &str) -> bool {
    EU_COUNTRIES.contains(&code.to_ascii_uppercase().as_str())
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty())
}

pub fn extract_ip(headers: &HeaderMap, connect: Option<SocketAddr>) -> String {
    for name in ["x-forwarded-for", "x-real-ip", "cf-connecting-ip", "true-client-ip"] {
        if let Some(v) = header_str(headers, name) {
            let first = v.split(',').next().unwrap_or("").trim();
            if !first.is_empty() {
                return clean_ip(first);
            }
        }
    }
    match connect {
        Some(addr) => clean_ip(&addr.ip().to_string()),
        None => String::new(),
    }
}

fn clean_ip(ip: &str) -> String {
    let ip = ip.trim();
    ip.strip_prefix("::ffff:").unwrap_or(ip).to_string()
}

pub fn client_ip_hash(ip: &str) -> String {
    sha256_hex(format!("{}|ip|{}", crate::util::process_secret(), ip))
}

pub fn identity_hash(ip: &str, ua: &str) -> String {
    sha256_hex(format!(
        "{}|identity|{}|{}",
        crate::util::process_secret(),
        ip,
        ua
    ))
}

/// Extract geographic data from a local MaxMind database (when configured) and
/// common reverse-proxy headers (Cloudflare, Vercel, custom).
pub fn extract_geo(reader: Option<&GeoReader>, headers: &HeaderMap, ip: &str) -> GeoInfo {
    let mut geo = GeoInfo {
        ip: ip.to_string(),
        country: "Unknown".into(),
        region: "Unknown".into(),
        city: "Unknown".into(),
        continent: "Unknown".into(),
        latitude: "Unknown".into(),
        longitude: "Unknown".into(),
    };

    if let Some(reader) = reader {
        if let Ok(addr) = ip.parse::<IpAddr>() {
            if let Ok(lookup) = reader.0.lookup(addr) {
                if let Ok(Some(city)) = lookup.decode::<maxminddb::geoip2::City>() {
                    if let Some(code) = city.country.iso_code {
                        geo.country = code.to_ascii_uppercase();
                    } else if let Some(name) = city.country.names.english {
                        geo.country = name.to_string();
                    }
                    if let Some(sub) = city.subdivisions.first() {
                        if let Some(name) = sub.names.english {
                            geo.region = name.to_string();
                        }
                    }
                    if let Some(name) = city.city.names.english {
                        geo.city = name.to_string();
                    }
                    if let Some(code) = city.continent.code {
                        geo.continent = code.to_string();
                    }
                    if let Some(lat) = city.location.latitude {
                        geo.latitude = format!("{lat:.3}");
                    }
                    if let Some(lon) = city.location.longitude {
                        geo.longitude = format!("{lon:.3}");
                    }
                }
            }
        }
    }

    // Reverse-proxy / CDN headers override or fill missing values.
    if let Some(v) = header_str(headers, "cf-ipcountry")
        .or_else(|| header_str(headers, "x-vercel-ip-country"))
        .or_else(|| header_str(headers, "x-country-code"))
        .or_else(|| header_str(headers, "x-geo-country"))
    {
        let v = v.to_ascii_uppercase();
        if v.len() == 2 && v.chars().all(|c| c.is_ascii_alphabetic()) {
            geo.country = v.clone();
            // Anycast/CDN country headers should not be overridden by a stale local lookup.
        }
    }
    if let Some(v) = header_str(headers, "x-vercel-ip-country-region")
        .or_else(|| header_str(headers, "x-geo-region"))
        .or_else(|| header_str(headers, "cf-region"))
    {
        geo.region = v.to_string();
    }
    if let Some(v) = header_str(headers, "x-vercel-ip-city")
        .or_else(|| header_str(headers, "x-geo-city"))
        .or_else(|| header_str(headers, "cf-ipcity"))
    {
        geo.city = crate::util::percent_decode(v);
    }
    if let Some(v) = header_str(headers, "x-vercel-ip-continent")
        .or_else(|| header_str(headers, "x-geo-continent"))
        .or_else(|| header_str(headers, "cf-ipcontinent"))
    {
        geo.continent = v.to_ascii_uppercase();
    }
    geo
}

const BOT_PATTERNS: &[&str] = &[
    "bot",
    "crawler",
    "spider",
    "slurp",
    "facebookexternalhit",
    "embedly",
    "quora link preview",
    "whatsapp",
    "discordbot",
    "telegrambot",
    "slackbot",
    "skypeuripreview",
    "lighthouse",
    "headlesschrome",
    "phantomjs",
    "pingdom",
    "uptimerobot",
    "googlebot",
    "bingbot",
    "yandexbot",
    "duckduckbot",
    "baiduspider",
    "applebot",
    "semrushbot",
    "ahrefsbot",
    "mj12bot",
    "bytespider",
    "petalbot",
    "twitterbot",
    "linkedinbot",
    "pinterestbot",
    "redditbot",
    "vkshare",
    "preview",
];

pub fn looks_like_bot(ua: &str) -> bool {
    if ua.trim().is_empty() {
        return false;
    }
    let lower = ua.to_ascii_lowercase();
    BOT_PATTERNS.iter().any(|p| lower.contains(p)) || woothee::is_crawler(ua)
}

pub fn detect_bot(headers: &HeaderMap, method: &str, ua: &str, has_bot_param: bool) -> bool {
    if has_bot_param || method.eq_ignore_ascii_case("HEAD") {
        return true;
    }
    if looks_like_bot(ua) {
        return true;
    }
    if let Some(referer) = header_str(headers, "referer") {
        let lower = referer.to_ascii_lowercase();
        if ["bot", "crawler", "spider"].iter().any(|p| lower.contains(p)) {
            return true;
        }
    }
    false
}

pub fn parse_ua(ua: &str) -> UaInfo {
    let trimmed = ua.trim();
    if trimmed.is_empty() {
        return UaInfo {
            device: "Desktop".into(),
            device_vendor: "Unknown".into(),
            device_model: "Unknown".into(),
            browser: "Unknown".into(),
            browser_version: "Unknown".into(),
            os: "Unknown".into(),
            os_version: "Unknown".into(),
            is_bot: false,
        };
    }
    let parser = woothee::parser::Parser::new();
    let parsed = parser.parse(trimmed);
    let is_bot = looks_like_bot(trimmed);
    match parsed {
        Some(r) => {
            let mut device = match r.category {
                "pc" => "Desktop",
                "smartphone" | "mobilephone" => "Mobile",
                "tablet" => "Tablet",
                "crawler" => "Bot",
                "appliance" => "Appliance",
                _ => {
                    if is_bot {
                        "Bot"
                    } else {
                        "Desktop"
                    }
                }
            };
            let browser = clean_name(r.name);
            let mut os = clean_name(r.os);
            // Woothee's iPhone/iPad datasets can leave the OS as "iPhone" or a
            // desktop-like value; normalize Apple mobile devices explicitly.
            let lower_ua = trimmed.to_ascii_lowercase();
            if lower_ua.contains("iphone") || lower_ua.contains("ipad") || lower_ua.contains("ipod")
                || os.to_ascii_lowercase().contains("ios")
            {
                os = "iOS".into();
                if lower_ua.contains("ipad") {
                    device = "Tablet";
                } else if device == "Desktop" || device == "Appliance" {
                    device = "Mobile";
                }
            }
            if lower_ua.contains("android") {
                os = "Android".into();
                if device == "Desktop" || device == "Appliance" {
                    device = "Mobile";
                }
            }
            UaInfo {
                device: device.into(),
                device_vendor: if r.vendor.is_empty() || r.vendor == "UNKNOWN" {
                    "Unknown".into()
                } else {
                    r.vendor.to_string()
                },
                device_model: "Unknown".into(),
                browser: if browser == "UNKNOWN" { "Unknown".into() } else { browser },
                browser_version: if r.version.is_empty() || r.version == "UNKNOWN" {
                    "Unknown".into()
                } else {
                    r.version.to_string()
                },
                os: if os == "UNKNOWN" { "Unknown".into() } else { os },
                os_version: if r.os_version.is_empty() || r.os_version == "UNKNOWN" {
                    "Unknown".into()
                } else {
                    r.os_version.to_string()
                },
                is_bot,
            }
        }
        None => UaInfo {
            device: if is_bot { "Bot".into() } else { "Desktop".into() },
            device_vendor: "Unknown".into(),
            device_model: "Unknown".into(),
            browser: if is_bot { "Bot".into() } else { "Unknown".into() },
            browser_version: "Unknown".into(),
            os: "Unknown".into(),
            os_version: "Unknown".into(),
            is_bot,
        },
    }
}

fn clean_name(s: &str) -> String {
    match s {
        "Windows 10" | "Windows 11" => "Windows".to_string(),
        "Mac OSX" => "macOS".to_string(),
        "Chrome Mobile" => "Chrome".to_string(),
        "Safari Mobile" => "Safari".to_string(),
        other => other.to_string(),
    }
}

/// Returns (referrer domain, full referrer URL).
pub fn referer_info(headers: &HeaderMap) -> (String, String) {
    let Some(raw) = header_str(headers, "referer") else {
        return ("(direct)".into(), "(direct)".into());
    };
    match url::Url::parse(raw) {
        Ok(u) => {
            let host = u.host_str().unwrap_or("").trim_start_matches("www.").to_ascii_lowercase();
            if host.is_empty() {
                ("(direct)".into(), raw.to_string())
            } else {
                (host, raw.to_string())
            }
        }
        Err(_) => ("(direct)".into(), raw.to_string()),
    }
}

/// Extract the request host (with port when present), honoring proxy headers.
pub fn request_host(headers: &HeaderMap) -> String {
    if let Some(v) = header_str(headers, "x-forwarded-host") {
        let first = v.split(',').next().unwrap_or("").trim();
        if !first.is_empty() {
            return first.to_ascii_lowercase();
        }
    }
    header_str(headers, "host")
        .map(|h| h.to_ascii_lowercase())
        .unwrap_or_else(|| "localhost".into())
}
