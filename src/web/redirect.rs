//! The redirector: resolves short links, enforces password / expiry / click
//! limits, applies geo, device and UTM targeting, records clicks and serves
//! cloaked or bot-proxied pages.
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use crate::dbapi::OptionalExtension;
use serde_json::json;
use std::net::SocketAddr;

use crate::auth;
use crate::geo::{self, GeoInfo, UaInfo};
use crate::models::{ClickEvent, Domain, Link, WorkspaceSplash};
use crate::util::*;

use super::common::*;
use super::{AppState, SharedState};

// ───────────────────────────── middleware / fallback ─────────────────────────────

/// If the request targets a custom domain added by a workspace, every path
/// (except static assets) is handled by the redirector instead of the app router.
pub async fn host_middleware(
    State(state): State<SharedState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path.starts_with("/assets/")
        || path == "/favicon.svg"
        || path == "/favicon.ico"
        || path == "/health"
    {
        return next.run(req).await;
    }
    let host = geo::request_host(req.headers());
    let host_no_port = host_without_port(&host);
    let Some(domain) = find_custom_domain(&state, &host_no_port) else {
        return next.run(req).await;
    };
    let (parts, body) = req.into_parts();
    let headers = parts.headers;
    let method = parts.method;
    let raw_path = parts.uri.path().to_string();
    let qs = parts.uri.query().unwrap_or("").to_string();
    let connect = parts
        .extensions
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0);
    let body_bytes: axum::body::Bytes = if method == Method::POST {
        axum::body::to_bytes(body, 64 * 1024).await.unwrap_or_default()
    } else {
        axum::body::Bytes::new()
    };
    handle_short_request(
        &state,
        &headers,
        &method,
        &raw_path,
        &qs,
        &domain.slug,
        Some(&domain),
        connect,
        &body_bytes,
    )
    .await
}

pub fn find_custom_domain(state: &AppState, host_no_port: &str) -> Option<Domain> {
    state
        .db
        .with(|c| {
            c.query_row(
                "SELECT d.*, (SELECT COUNT(*) FROM links l WHERE l.domain = d.slug) AS link_count
                 FROM domains d WHERE d.slug = ?1 COLLATE NOCASE",
                [host_no_port],
                Domain::from_row,
            )
            .optional()
        })
        .ok()
        .flatten()
}

/// Axum fallback for the app host: any unmatched path is treated as a short
/// link key on the deployment's default domain.
pub async fn fallback(State(state): State<SharedState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let headers = parts.headers;
    let method = parts.method;
    let raw_path = parts.uri.path().to_string();
    let qs = parts.uri.query().unwrap_or("").to_string();
    let connect = parts
        .extensions
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0);
    if method == Method::POST {
        let body_bytes = axum::body::to_bytes(body, 64 * 1024).await.unwrap_or_default();
        return handle_short_request(
            &state,
            &headers,
            &method,
            &raw_path,
            &qs,
            &state.config.default_domain,
            None,
            connect,
            &body_bytes,
        )
        .await;
    }
    if !matches!(method, Method::GET | Method::HEAD) {
        return status_page(
            &state,
            StatusCode::NOT_FOUND,
            &headers,
            json!({
                "icon": "globe",
                "heading": "Page not found",
                "message": "This page does not exist on UniGo.",
                "code": "404",
            }),
        )
        .await;
    }
    handle_short_request(
        &state,
        &headers,
        &method,
        &raw_path,
        &qs,
        &state.config.default_domain,
        None,
        connect,
        &axum::body::Bytes::new(),
    )
    .await
}

// ───────────────────────────── helpers ─────────────────────────────

const X_ROBOTS_TAG: header::HeaderName = header::HeaderName::from_static("x-robots-tag");

fn parse_query_pairs(qs: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(qs.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn query_has(pairs: &[(String, String)], key: &str) -> bool {
    pairs.iter().any(|(k, _)| k == key)
}

fn query_get<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn build_path_query(raw_path: &str, pairs: &[(String, String)]) -> String {
    if pairs.is_empty() {
        raw_path.to_string()
    } else {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in pairs {
            ser.append_pair(k, v);
        }
        format!("{raw_path}?{}", ser.finish())
    }
}

fn internal_param(key: &str) -> bool {
    matches!(
        key,
        "unigo-no-track"
            | "redir_url"
            | "qr"
            | "skip_deeplink_preview"
            | "pw"
            | "error"
            | "unigo_client_reference_id"
            | "unigo_id"
    )
}

fn set_query(pairs: &mut Vec<(String, String)>, key: &str, value: &str) {
    pairs.retain(|(k, _)| k != key);
    pairs.push((key.to_string(), value.to_string()));
}

/// Choose the targeted destination URL and merge the link's UTM parameters,
/// the incoming query parameters and the click id.
pub fn build_final_url(
    link: &Link,
    incoming: &[(String, String)],
    country: &str,
    os: &str,
    click_id: &str,
    allow_click_id: bool,
) -> String {
    use std::collections::HashMap;

    let lower_os = os.to_ascii_lowercase();
    let geo_map: HashMap<String, String> = link
        .geo
        .as_deref()
        .and_then(|g| serde_json::from_str(g).ok())
        .unwrap_or_default();

    let mut chosen: &str = &link.url;
    if lower_os.contains("ios") {
        if let Some(v) = link.ios.as_deref().filter(|s| !s.is_empty()) {
            chosen = v;
        }
    } else if lower_os.contains("android") {
        if let Some(v) = link.android.as_deref().filter(|s| !s.is_empty()) {
            chosen = v;
        }
    }
    if chosen == link.url {
        if let Some(v) = geo_map.get(&country.to_ascii_uppercase()) {
            chosen = v;
        }
    }

    let Ok(mut dest) = url::Url::parse(chosen) else {
        return link.url.clone();
    };

    let mut pairs: Vec<(String, String)> = dest
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    // 1. Link-level UTM parameters.
    let utm_pairs: [(&str, Option<&str>); 6] = [
        ("utm_source", link.utm_source.as_deref()),
        ("utm_medium", link.utm_medium.as_deref()),
        ("utm_campaign", link.utm_campaign.as_deref()),
        ("utm_term", link.utm_term.as_deref()),
        ("utm_content", link.utm_content.as_deref()),
        ("ref", link.ref_param.as_deref()),
    ];
    for (k, v) in utm_pairs {
        if let Some(v) = v {
            if !v.is_empty() {
                set_query(&mut pairs, k, v);
            }
        }
    }

    // 2. Incoming query parameters override destination and UTM params.
    let client_ref_mode = incoming
        .iter()
        .any(|(k, v)| k == "unigo_client_reference_id" && v == "1");
    for (k, v) in incoming {
        if internal_param(k) {
            continue;
        }
        set_query(&mut pairs, k, v);
    }

    // 3. Click id for attribution.
    if allow_click_id && !click_id.is_empty() {
        if client_ref_mode {
            set_query(&mut pairs, "client_reference_id", &format!("unigo_id_{click_id}"));
        } else {
            set_query(&mut pairs, "unigo_id", click_id);
        }
    }

    dest.set_query(None);
    if !pairs.is_empty() {
        let mut qp = dest.query_pairs_mut();
        for (k, v) in &pairs {
            qp.append_pair(k, v);
        }
    }
    dest.to_string()
}

fn redirect_to(location: &str, link: Option<&Link>) -> Response {
    let mut resp = Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    if let Some(l) = link {
        if !l.do_index {
            resp.headers_mut()
                .insert("x-robots-tag", HeaderValue::from_static("noindex"));
        }
    }
    resp
}

fn render_template(state: &AppState, template: &str, ctx: &serde_json::Value) -> Option<String> {
    state
        .env
        .get_template(template)
        .and_then(|t| t.render(minijinja::value::Serde(ctx)))
        .map_err(|e| tracing::error!("Template error in {template}: {e}"))
        .ok()
}

async fn status_page(
    state: &AppState,
    status: StatusCode,
    headers: &HeaderMap,
    extra: serde_json::Value,
) -> Response {
    let mut map = serde_json::Map::new();
    map.insert("app_name".into(), json!("UniGo"));
    map.insert("app_url".into(), json!(main_app_url(state, headers)));
    if let serde_json::Value::Object(m) = extra {
        for (k, v) in m {
            map.insert(k, v);
        }
    }
    match render_template(state, "status.html", &serde_json::Value::Object(map)) {
        Some(body) => {
            let mut resp = (
                status,
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-store"),
                    (X_ROBOTS_TAG, "noindex"),
                ],
                body,
            )
                .into_response();
            resp.headers_mut()
                .insert("x-robots-tag", HeaderValue::from_static("noindex"));
            resp
        }
        None => (status, "Link unavailable").into_response(),
    }
}

async fn not_found_page(
    state: &AppState,
    headers: &HeaderMap,
    domain_opt: Option<&Domain>,
    key: &str,
) -> Response {
    if let Some(d) = domain_opt {
        if let Some(url) = &d.not_found_url {
            return redirect_to(url, None);
        }
    }
    status_page(
        state,
        StatusCode::NOT_FOUND,
        headers,
        json!({
            "key": key,
            "icon": "globe",
            "heading": "Link not found",
            "message": "This link does not exist on UniGo. Please check the URL and try again.",
            "code": "404",
        }),
    )
    .await
}

async fn expired_page(
    state: &AppState,
    headers: &HeaderMap,
    link: &Link,
    domain_opt: Option<&Domain>,
) -> Response {
    if let Some(url) = &link.expired_url {
        return redirect_to(url, None);
    }
    if let Some(d) = domain_opt {
        if let Some(url) = &d.expired_url {
            return redirect_to(url, None);
        }
    }
    status_page(
        state,
        StatusCode::GONE,
        headers,
        json!({
            "key": link.key,
            "icon": "clock",
            "heading": "Link expired",
            "message": "This link has expired and is no longer available.",
            "code": "410",
        }),
    )
    .await
}

async fn maxed_page(state: &AppState, headers: &HeaderMap, link: &Link) -> Response {
    status_page(
        state,
        StatusCode::GONE,
        headers,
        json!({
            "key": link.key,
            "icon": "hash",
            "heading": "Link limit reached",
            "message": "This link has reached its click limit and is no longer active.",
            "code": "410",
        }),
    )
    .await
}

fn pw_cookie_valid(headers: &HeaderMap, link: &Link) -> bool {
    let Some(hash) = &link.password_hash else {
        return true;
    };
    let Some(cookie) = auth::cookie_value(headers, &format!("unigo_pw_{}", link.id)) else {
        return false;
    };
    constant_time_eq(&cookie, &auth::link_pw_cookie_value(&link.id, hash))
}

fn add_pw_cookie(resp: &mut Response, headers: &HeaderMap, link: &Link) {
    if let Some(hash) = &link.password_hash {
        let value = auth::link_pw_cookie_value(&link.id, hash);
        let cookie = auth::build_cookie(
            headers,
            &format!("unigo_pw_{}", link.id),
            &value,
            30 * 24 * 3600,
            true,
        );
        if let Ok(v) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().append("set-cookie", v);
        }
    }
}

fn password_page(
    state: &AppState,
    headers: &HeaderMap,
    raw_path: &str,
    query: &[(String, String)],
    link: &Link,
    error: Option<&str>,
) -> Response {
    let action_pairs: Vec<(String, String)> = query
        .iter()
        .filter(|(k, _)| k != "error" && k != "pw")
        .cloned()
        .collect();
    let action = build_path_query(raw_path, &action_pairs);
    let error_message = match error {
        Some("invalid") => Some("Incorrect password. Please try again."),
        Some("ratelimited") => Some("Too many attempts. Please wait a minute and try again."),
        _ => None,
    };
    let mut map = serde_json::Map::new();
    map.insert("app_name".into(), json!("UniGo"));
    map.insert("app_url".into(), json!(main_app_url(state, headers)));
    map.insert(
        "display".into(),
        json!(format!("{}/{}", link.domain, link.key)),
    );
    map.insert(
        "title".into(),
        json!(link
            .title
            .clone()
            .unwrap_or_else(|| format!("{}/{}", link.domain, link.key))),
    );
    map.insert("action".into(), json!(action));
    map.insert("error".into(), json!(error_message));
    match render_template(state, "redirect/password.html", &serde_json::Value::Object(map)) {
        Some(body) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
                (X_ROBOTS_TAG, "noindex"),
            ],
            body,
        )
            .into_response(),
        None => (StatusCode::INTERNAL_SERVER_ERROR, "Password page unavailable").into_response(),
    }
}

fn splash_config_for(state: &AppState, link: &Link, allow: bool) -> Option<WorkspaceSplash> {
    if !allow || link.splash_override == Some(false) {
        return None;
    }
    let cfg = crate::db::workspace_splash(&state.db, &link.workspace_id);
    crate::db::splash_resolved(link.splash_override, &cfg).then_some(cfg)
}

fn splash_page(
    state: &AppState,
    headers: &HeaderMap,
    link: &Link,
    destination: &str,
    cfg: &WorkspaceSplash,
) -> Response {
    let destination_host = url::Url::parse(destination)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_else(|| link.domain.clone());
    let logo_url = cfg
        .logo_url
        .clone()
        .or_else(|| cfg.workspace_logo_url.clone());
    let ctx = json!({
        "workspace_name": cfg.workspace_name,
        "logo_url": logo_url,
        "right_logo_url": cfg.right_logo_url,
        "title": cfg.title,
        "subtitle": cfg.subtitle,
        "button_text": cfg.button_text,
        "countdown": cfg.countdown.clamp(1, 30),
        "bg_color": cfg.bg_color,
        "accent_color": cfg.accent_color,
        "bg_image_url": cfg.bg_image_url,
        "short_display": format!("{}/{}", link.domain, link.key),
        "destination_host": destination_host,
        "destination": destination,
    });
    match render_template(state, "redirect/splash.html", &ctx) {
        Some(body) => {
            let mut resp = (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
                    (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                    (X_ROBOTS_TAG, HeaderValue::from_static("noindex")),
                ],
                body,
            )
                .into_response();
            let _ = headers;
            resp.headers_mut().insert("x-robots-tag", HeaderValue::from_static("noindex"));
            resp
        }
        None => redirect_to(destination, Some(link)),
    }
}

fn proxy_page(link: &Link, destination: &str) -> Response {
    let title = link.title.clone().unwrap_or_else(|| destination.to_string());
    let description = link.description.clone().unwrap_or_default();
    let image = link.image.clone().unwrap_or_default();
    let video = link.video.clone().unwrap_or_default();
    let dest_attr = html_escape(destination);
    let img_tag = if !image.is_empty() {
        format!(
            "<meta property=\"og:image\" content=\"{}\" />\n",
            html_escape(&image)
        )
    } else {
        String::new()
    };
    let video_tag = if !video.is_empty() {
        format!(
            "<meta property=\"og:video\" content=\"{}\" />\n",
            html_escape(&video)
        )
    } else {
        String::new()
    };
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>{title}</title>\
         <meta name=\"description\" content=\"{description}\" />\
         <meta property=\"og:title\" content=\"{title}\" />\
         <meta property=\"og:description\" content=\"{description}\" />\
         {img_tag}{video_tag}\
         <meta name=\"twitter:card\" content=\"summary_large_image\" />\
         <meta http-equiv=\"refresh\" content=\"0; url={dest_attr}\" />\
         </head><body style=\"font-family:system-ui,sans-serif;padding:2rem\">\
         <p>Redirecting to <a href=\"{dest_attr}\">{dest_attr}</a>…</p>\
         <script>window.location.replace({dest_js});</script>\
         </body></html>",
        title = html_escape(&title),
        description = html_escape(&description),
        dest_js = serde_json::to_string(destination).unwrap_or_else(|_| "\"\"".into()),
    );
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

fn cloak_page(state: &AppState, link: &Link, destination: &str) -> Response {
    let title = link
        .title
        .clone()
        .unwrap_or_else(|| format!("{}/{}", link.domain, link.key));
    let ctx = json!({
        "app_name": "UniGo",
        "title": title,
        "destination": destination,
    });
    match render_template(state, "redirect/cloak.html", &ctx) {
        Some(body) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        None => redirect_to(destination, Some(link)),
    }
}

// ───────────────────────────── unified short link handler ─────────────────────────────

#[allow(clippy::too_many_arguments)]
async fn handle_short_request(
    state: &SharedState,
    headers: &HeaderMap,
    method: &Method,
    raw_path: &str,
    qs: &str,
    domain: &str,
    domain_opt: Option<&Domain>,
    connect: Option<SocketAddr>,
    body: &[u8],
) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD | Method::POST) {
        return (StatusCode::METHOD_NOT_ALLOWED, "Method not allowed").into_response();
    }
    let query = parse_query_pairs(qs);
    let key = percent_decode(raw_path.trim_start_matches('/'))
        .trim_end_matches('/')
        .to_ascii_lowercase();
    if key.is_empty() {
        return not_found_page(state, headers, domain_opt, "").await;
    }

    let Some(mut link) = super::links::get_cached_link(state, domain, &key).await else {
        return not_found_page(state, headers, domain_opt, &key).await;
    };

    // POST is the password unlock form.
    if *method == Method::POST {
        return unlock_with_body(state, headers, raw_path, &query, &link, connect, body).await;
    }

    let now = now_ms();
    if link.is_expired(now) {
        return expired_page(state, headers, &link, domain_opt).await;
    }
    if link.is_maxed() {
        return maxed_page(state, headers, &link).await;
    }

    let ip = geo::extract_ip(headers, connect);
    let ua_str = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let ua = geo::parse_ua(&ua_str);
    let has_bot_param = query_has(&query, "bot");
    let is_bot = geo::detect_bot(headers, method.as_str(), &ua_str, has_bot_param);
    let no_track = is_bot
        || headers.contains_key("unigo-no-track")
        || query_has(&query, "unigo-no-track");

    // Password gate.
    let mut grant_cookie = false;
    if let Some(hash) = link.password_hash.clone() {
        let mut ok = pw_cookie_valid(headers, &link);
        if !ok {
            if let Some(pw) = query_get(&query, "pw") {
                if auth::verify_link_password(pw, &hash) {
                    ok = true;
                    grant_cookie = true;
                }
            }
        }
        if !ok {
            return password_page(state, headers, raw_path, &query, &link, query_get(&query, "error"));
        }
    }

    // Optional unique-click window: ignore repeat clicks from the same
    // visitor (IP + user agent) within UNIGO_CLICK_DEDUP_SECS, similar to Dub.
    let mut skip_tracking = no_track;
    if !skip_tracking && state.config.click_dedup_secs > 0 {
        let identity = geo::identity_hash(&ip, &ua_str);
        let dedup_key = format!("unigo:dedup:{}:{}:{}", domain, key, identity);
        if !state
            .kv
            .set_nx_ex(&dedup_key, state.config.click_dedup_secs as u64)
            .await
        {
            skip_tracking = true;
        }
    }

    let geo_info = {
        let guard = state.geoip.read();
        geo::extract_geo(guard.as_ref(), headers, &ip)
    };
    let click_id = random_string(ALPHABET_BASE62, 16);
    let final_url = build_final_url(&link, &query, &geo_info.country, &ua.os, &click_id, !skip_tracking);

    // Social preview proxy for bots.
    if is_bot && link.proxy {
        let mut resp = proxy_page(&link, &final_url);
        if grant_cookie {
            add_pw_cookie(&mut resp, headers, &link);
        }
        return resp;
    }

    if !skip_tracking {
        match consume_click(state, &link, now) {
            Ok(false) => return maxed_page(state, headers, &link).await,
            Ok(true) => {
                link.clicks += 1;
                link.last_clicked_at = Some(now);
            }
            Err(e) => tracing::error!("Failed to update click counter: {e}"),
        }
        let event = build_click_event(
            state, &link, domain, &key, &final_url, &geo_info, &ua, &ua_str, &ip, headers, &query,
            &click_id,
        );
        crate::services::click::enqueue_or_insert(state, &event).await;
        dispatch_click_webhook(state, &link, &event);
    }

    let splash_cfg = splash_config_for(state, &link, *method == Method::GET && !is_bot);
    let mut resp = if let Some(cfg) = splash_cfg {
        splash_page(state, headers, &link, &final_url, &cfg)
    } else if link.rewrite {
        cloak_page(state, &link, &final_url)
    } else {
        redirect_to(&final_url, Some(&link))
    };
    if grant_cookie {
        add_pw_cookie(&mut resp, headers, &link);
    }
    resp
}

/// Atomically increment the click counter, enforcing `max_clicks`.
/// Returns Ok(false) when the link has reached its click limit.
fn consume_click(state: &AppState, link: &Link, now: i64) -> crate::dbapi::Result<bool> {
    let updated = state.db.with(|c| {
        c.execute(
            "UPDATE links SET clicks = clicks + 1, last_clicked_at = ?1
             WHERE id = ?2 AND (max_clicks IS NULL OR clicks < max_clicks)",
            crate::dbapi::params![now, link.id],
        )
    })?;
    Ok(updated > 0)
}

#[allow(clippy::too_many_arguments)]
fn build_click_event(
    state: &AppState,
    link: &Link,
    domain: &str,
    key: &str,
    final_url: &str,
    geo_info: &GeoInfo,
    ua: &UaInfo,
    ua_str: &str,
    ip: &str,
    headers: &HeaderMap,
    query: &[(String, String)],
    click_id: &str,
) -> ClickEvent {
    let _ = state;
    let (referer, referer_url) = geo::referer_info(headers);
    let is_qr = query_get(query, "qr") == Some("1");
    let trigger = if is_qr { "qr" } else { "link" };
    let stored_ip = if geo::is_eu_country(&geo_info.country) {
        String::new()
    } else {
        ip.to_string()
    };
    let or_unknown = |s: &str| {
        if s.is_empty() {
            "Unknown".to_string()
        } else {
            s.to_string()
        }
    };
    ClickEvent {
        click_id: click_id.to_string(),
        workspace_id: link.workspace_id.clone(),
        link_id: link.id.clone(),
        domain: domain.to_string(),
        key: key.to_string(),
        url: final_url.to_string(),
        timestamp: now_ms(),
        identity_hash: geo::identity_hash(ip, ua_str),
        ip: stored_ip,
        ip_hash: geo::client_ip_hash(ip),
        country: or_unknown(&geo_info.country),
        region: or_unknown(&geo_info.region),
        city: or_unknown(&geo_info.city),
        continent: or_unknown(&geo_info.continent),
        latitude: geo_info.latitude.clone(),
        longitude: geo_info.longitude.clone(),
        device: ua.device.clone(),
        device_vendor: ua.device_vendor.clone(),
        device_model: ua.device_model.clone(),
        browser: ua.browser.clone(),
        browser_version: ua.browser_version.clone(),
        os: ua.os.clone(),
        os_version: ua.os_version.clone(),
        referer,
        referer_url,
        ua: ua_str.chars().take(512).collect(),
        bot: false,
        qr: is_qr,
        trigger: trigger.to_string(),
    }
}

fn dispatch_click_webhook(state: &SharedState, link: &Link, ev: &ClickEvent) {
    let has_hooks: bool = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM webhooks WHERE workspace_id = ?1 AND disabled_at IS NULL AND triggers LIKE '%link.clicked%'",
                [&link.workspace_id],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n > 0)
        .unwrap_or(false);
    if !has_hooks {
        return;
    }
    let mut payload = crate::services::webhooks::link_payload(link);
    if let serde_json::Value::Object(ref mut m) = payload {
        m.insert(
            "click".into(),
            json!({
                "clickId": ev.click_id,
                "timestamp": ev.timestamp,
                "country": ev.country,
                "city": ev.city,
                "device": ev.device,
                "browser": ev.browser,
                "os": ev.os,
                "referer": ev.referer,
                "trigger": ev.trigger,
                "url": ev.url,
            }),
        );
    }
    crate::services::webhooks::spawn_dispatch(state, &link.workspace_id, "link.clicked", payload);
}

async fn unlock_with_body(
    state: &SharedState,
    headers: &HeaderMap,
    raw_path: &str,
    query: &[(String, String)],
    link: &Link,
    connect: Option<SocketAddr>,
    body: &[u8],
) -> Response {
    let Some(hash) = link.password_hash.clone() else {
        // Nothing to unlock; send the visitor to the short link.
        return redirect_to(raw_path, Some(link));
    };
    let now = now_ms();
    if link.is_expired(now) {
        return expired_page(state, headers, link, None).await;
    }
    if link.is_maxed() {
        return maxed_page(state, headers, link).await;
    }
    let ip = geo::extract_ip(headers, connect);
    if !crate::ratelimit::allow_unlock(&state.kv, &ip, &link.id).await {
        let mut pairs: Vec<(String, String)> = query
            .iter()
            .filter(|(k, _)| k != "error" && k != "pw")
            .cloned()
            .collect();
        pairs.push(("error".into(), "ratelimited".into()));
        return redirect_to(&build_path_query(raw_path, &pairs), Some(link));
    }
    let form: Vec<(String, String)> = url::form_urlencoded::parse(body)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let password = query_get(&form, "password").unwrap_or("");
    if !auth::verify_link_password(password, &hash) {
        let mut pairs: Vec<(String, String)> = query
            .iter()
            .filter(|(k, _)| k != "error" && k != "pw")
            .cloned()
            .collect();
        pairs.push(("error".into(), "invalid".into()));
        return redirect_to(&build_path_query(raw_path, &pairs), Some(link));
    }

    let mut link = link.clone();
    let ua_str = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let ua = geo::parse_ua(&ua_str);
    let geo_info = {
        let guard = state.geoip.read();
        geo::extract_geo(guard.as_ref(), headers, &ip)
    };
    let click_id = random_string(ALPHABET_BASE62, 16);
    let final_url = build_final_url(&link, query, &geo_info.country, &ua.os, &click_id, true);

    match consume_click(state, &link, now) {
        Ok(false) => return maxed_page(state, headers, &link).await,
        Ok(true) => {
            link.clicks += 1;
            link.last_clicked_at = Some(now);
        }
        Err(e) => tracing::error!("Failed to update click counter: {e}"),
    }
    let event = build_click_event(
        state, &link, &link.domain.clone(), &link.key.clone(), &final_url, &geo_info, &ua, &ua_str,
        &ip, headers, query, &click_id,
    );
    crate::services::click::enqueue_or_insert(state, &event).await;
    dispatch_click_webhook(state, &link, &event);

    if let Some(cfg) = splash_config_for(state, &link, true) {
        let mut resp = splash_page(state, headers, &link, &final_url, &cfg);
        add_pw_cookie(&mut resp, headers, &link);
        return resp;
    }
    let mut resp = if link.rewrite {
        cloak_page(state, &link, &final_url)
    } else {
        let mut r = redirect_to(&final_url, Some(&link));
        *r.status_mut() = StatusCode::SEE_OTHER;
        r
    };
    add_pw_cookie(&mut resp, headers, &link);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_link() -> Link {
        Link {
            id: "lnk_test".into(),
            workspace_id: "ws_test".into(),
            domain: "go.test".into(),
            key: "launch".into(),
            url: "https://example.com/launch?existing=1".into(),
            title: None,
            description: None,
            image: None,
            video: None,
            proxy: false,
            rewrite: false,
            archived: false,
            expires_at: None,
            expired_url: None,
            password_hash: None,
            max_clicks: None,
            clicks: 0,
            leads: 0,
            sales: 0,
            sale_amount: 0,
            last_clicked_at: None,
            track_conversion: false,
            do_index: false,
            ios: Some("https://apps.apple.com/app".into()),
            android: Some("https://play.google.com/store/apps/details?id=app".into()),
            geo: Some(r#"{"DE":"https://example.com/de","GB":"https://example.com/uk"}"#.into()),
            utm_source: Some("newsletter".into()),
            utm_medium: Some("email".into()),
            utm_campaign: Some("spring".into()),
            utm_term: None,
            utm_content: None,
            ref_param: Some("unigo".into()),
            comments: None,
            folder_id: None,
            splash_override: None,
            created_by: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn merges_utms_overrides_and_click_id() {
        let link = sample_link();
        let url = build_final_url(&link, &pairs(&[("existing", "2"), ("utm_source", "social"), ("qr", "1")]), "FR", "Windows", "abc123", true);
        assert!(url.starts_with("https://example.com/launch?"));
        assert!(url.contains("existing=2"));
        assert!(url.contains("utm_source=social"));
        assert!(url.contains("utm_medium=email"));
        assert!(url.contains("utm_campaign=spring"));
        assert!(url.contains("ref=unigo"));
        assert!(url.contains("unigo_id=abc123"));
        assert!(!url.contains("qr="));
        // No duplicate keys.
        assert_eq!(url.matches("utm_source=").count(), 1);
    }

    #[test]
    fn strips_internal_params_and_supports_no_track() {
        let link = sample_link();
        let url = build_final_url(
            &link,
            &pairs(&[("unigo-no-track", "1"), ("unigo_id", "forged"), ("pw", "secret"), ("keep", "yes")]),
            "FR",
            "Windows",
            "abc123",
            false,
        );
        assert!(url.contains("keep=yes"));
        assert!(!url.contains("unigo-no-track"));
        assert!(!url.contains("forged"));
        assert!(!url.contains("pw="));
        assert!(!url.contains("unigo_id="));
    }

    #[test]
    fn client_reference_id_mode() {
        let link = sample_link();
        let url = build_final_url(&link, &pairs(&[("unigo_client_reference_id", "1")]), "FR", "Windows", "abc123", true);
        assert!(url.contains("client_reference_id=unigo_id_abc123"));
        assert!(!url.contains("unigo_client_reference_id"));
        assert!(!url.contains("unigo_id=abc123"));
    }

    #[test]
    fn device_and_geo_targeting() {
        let link = sample_link();
        let ios = build_final_url(&link, &[], "DE", "iOS", "c1", false);
        assert!(ios.starts_with("https://apps.apple.com/app"));
        let android = build_final_url(&link, &[], "DE", "Android", "c1", false);
        assert!(android.starts_with("https://play.google.com/store/apps/details?id=app"));
        let de = build_final_url(&link, &[], "DE", "Windows", "c1", false);
        assert!(de.starts_with("https://example.com/de"));
        let gb = build_final_url(&link, &[], "gb", "macOS", "c1", false);
        assert!(gb.starts_with("https://example.com/uk"));
        let other = build_final_url(&link, &[], "FR", "Windows", "c1", false);
        assert!(other.starts_with("https://example.com/launch"));
    }

    #[test]
    fn parses_queries_and_paths() {
        let q = parse_query_pairs("a=1&b=hello+world&c=%2F");
        assert_eq!(query_get(&q, "b"), Some("hello world"));
        assert_eq!(query_get(&q, "c"), Some("/"));
        assert!(query_has(&q, "a"));
        assert_eq!(build_path_query("/go", &pairs(&[("error", "invalid")])), "/go?error=invalid");
        assert_eq!(build_path_query("/go", &[]), "/go");
    }
}
