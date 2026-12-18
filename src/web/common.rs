//! Shared request helpers: extractors, page rendering, workspace context.
use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use minijinja::value::Serde as MjSerde;
use minijinja::Value as MjValue;
use serde_json::{json, Map, Value};

use crate::auth::{self, Flash};
use crate::db::{workspace_usage, Db, Usage};
use crate::models::{Role, User, Workspace, WorkspaceSummary};
use crate::util::now_ms;

use super::AppState;

// ───────────────────────────── errors ─────────────────────────────

#[derive(Debug)]
pub enum AppError {
    /// Pass a fully formed response straight through.
    Response(Response),
    Http {
        status: StatusCode,
        title: String,
        message: String,
    },
    Internal(String),
}

impl AppError {
    pub fn not_found(msg: &str) -> Self {
        AppError::Http {
            status: StatusCode::NOT_FOUND,
            title: "Page not found".into(),
            message: msg.to_string(),
        }
    }
    pub fn forbidden(msg: &str) -> Self {
        AppError::Http {
            status: StatusCode::FORBIDDEN,
            title: "Permission denied".into(),
            message: msg.to_string(),
        }
    }
    pub fn bad_request(msg: &str) -> Self {
        AppError::Http {
            status: StatusCode::BAD_REQUEST,
            title: "Bad request".into(),
            message: msg.to_string(),
        }
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        tracing::error!("Internal error: {msg}");
        AppError::Internal(msg)
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::internal(format!("database error: {e}"))
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::Response(resp) => resp,
            AppError::Http {
                status,
                title,
                message,
            } => {
                let body = format!(
                    r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title} · UniGo</title><link rel="stylesheet" href="/assets/css/app.css"><link rel="icon" href="/assets/favicon.svg" type="image/svg+xml"></head><body class="public-body"><main class="error-shell"><div class="error-card"><a class="brand" href="/"><span class="brand-mark">U</span><span>UniGo</span></a><span class="error-code">{code}</span><h1>{title}</h1><p>{message}</p><a class="btn btn-primary" href="/">Back to UniGo</a></div></main></body></html>"#,
                    code = status.as_u16(),
                    title = crate::util::html_escape(&title),
                    message = crate::util::html_escape(&message),
                );
                (
                    status,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    body,
                )
                    .into_response()
            }
            AppError::Internal(detail) => {
                let body = format!(
                    r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Something went wrong · UniGo</title><link rel="stylesheet" href="/assets/css/app.css"><link rel="icon" href="/assets/favicon.svg" type="image/svg+xml"></head><body class="public-body"><main class="error-shell"><div class="error-card"><a class="brand" href="/"><span class="brand-mark">U</span><span>UniGo</span></a><span class="error-code">500</span><h1>Something went wrong</h1><p>An unexpected error occurred. Please try again.</p><a class="btn btn-primary" href="/">Back to UniGo</a><p class="error-detail">{}</p></div></main></body></html>"#,
                    crate::util::html_escape(&detail)
                );
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    body,
                )
                    .into_response()
            }
        }
    }
}

pub type AppResult<T = Response> = Result<T, AppError>;

// ───────────────────────────── form / query extractors ─────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct FormData {
    pairs: Vec<(String, String)>,
}

impl FormData {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
    pub fn str(&self, key: &str) -> String {
        self.get(key).unwrap_or("").to_string()
    }
    pub fn trimmed(&self, key: &str) -> Option<String> {
        let v = self.get(key)?.trim();
        if v.is_empty() {
            None
        } else {
            Some(v.to_string())
        }
    }
    pub fn all(&self, key: &str) -> Vec<String> {
        self.pairs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .collect()
    }
    pub fn bool(&self, key: &str) -> bool {
        matches!(
            self.get(key).map(|v| v.trim().to_ascii_lowercase()),
            Some(ref v) if matches!(v.as_str(), "1" | "true" | "on" | "yes")
        )
    }
}

impl<S: Send + Sync> FromRequest<S> for FormData {
    type Rejection = AppError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let bytes: Bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024 * 2)
            .await
            .map_err(|_| AppError::bad_request("Request body is too large."))?;
        let pairs = url::form_urlencoded::parse(&bytes)
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        Ok(FormData { pairs })
    }
}

pub type QueryMap = std::collections::HashMap<String, String>;

pub fn q_get(q: &QueryMap, key: &str) -> Option<String> {
    q.get(key).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

// ───────────────────────────── response helpers ─────────────────────────────

pub fn html_response(status: StatusCode, body: String) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

/// 303 redirect, optionally setting a flash cookie.
pub fn redirect_response(
    location: &str,
    flash: Option<(&str, &str)>,
    headers: Option<&HeaderMap>,
) -> Response {
    let mut resp = (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, location.to_string())],
    )
        .into_response();
    if let (Some((kind, msg)), Some(req_headers)) = (flash, headers) {
        if let Ok(v) = HeaderValue::from_str(&auth::flash_cookie(req_headers, kind, msg)) {
            resp.headers_mut().append("set-cookie", v);
        }
    }
    resp
}

/// HTMX: refresh the whole page, with a flash toast shown after reload.
pub fn hx_refresh(headers: &HeaderMap, kind: &str, msg: &str) -> Response {
    let mut resp = StatusCode::OK.into_response();
    resp.headers_mut()
        .insert("hx-refresh", HeaderValue::from_static("true"));
    if let Ok(v) = HeaderValue::from_str(&auth::flash_cookie(headers, kind, msg)) {
        resp.headers_mut().append("set-cookie", v);
    }
    resp
}

/// HTMX: client-side redirect (full page load), optionally with a flash toast.
pub fn hx_redirect(headers: &HeaderMap, location: &str, flash: Option<(&str, &str)>) -> Response {
    let mut resp = StatusCode::OK.into_response();
    if let Ok(v) = HeaderValue::from_str(location) {
        resp.headers_mut().insert("hx-redirect", v);
    }
    if let Some((kind, msg)) = flash {
        if let Ok(v) = HeaderValue::from_str(&auth::flash_cookie(headers, kind, msg)) {
            resp.headers_mut().append("set-cookie", v);
        }
    }
    resp
}

// ───────────────────────────── request info ─────────────────────────────

pub fn scheme(headers: &HeaderMap) -> String {
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(',').next().unwrap_or("").trim().to_ascii_lowercase())
        .unwrap_or_default();
    if proto == "https" {
        "https".into()
    } else {
        "http".into()
    }
}

/// Public base URL of this deployment (no trailing slash), derived from config
/// or the incoming request.
pub fn app_url(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(base) = &state.config.base_url {
        return base.trim_end_matches('/').to_string();
    }
    let host = crate::geo::request_host(headers);
    format!("{}://{}", scheme(headers), host)
}

/// Public URL of the app's main host (used on custom-domain error pages).
pub fn main_app_url(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(base) = &state.config.base_url {
        return base.clone();
    }
    format!("{}://{}", scheme(headers), state.config.default_domain)
}

pub fn real_ip(_state: &AppState, headers: &HeaderMap, connect: Option<std::net::SocketAddr>) -> String {
    crate::geo::extract_ip(headers, connect)
}

// ───────────────────────────── auth helpers ─────────────────────────────

pub fn current_user(state: &AppState, headers: &HeaderMap) -> Option<User> {
    let token = auth::cookie_value(headers, auth::SESSION_COOKIE)?;
    auth::user_from_session(&state.db, &token)
}

pub fn user_workspaces(db: &Db, user_id: &str) -> Vec<WorkspaceSummary> {
    db.with(|c| {
        let mut stmt = c.prepare(
            "SELECT w.id, w.name, w.slug, w.logo_url, w.plan, m.role
             FROM workspace_members m JOIN workspaces w ON w.id = m.workspace_id
             WHERE m.user_id = ?1 ORDER BY m.created_at ASC",
        )?;
        let rows = stmt.query_map([user_id], |row| {
            Ok(WorkspaceSummary {
                id: row.get("id")?,
                name: row.get("name")?,
                slug: row.get("slug")?,
                logo_url: row.get("logo_url")?,
                plan: row.get("plan")?,
                role: crate::models::parse_role(&row.get::<_, String>("role")?),
            })
        })?;
        rows.collect()
    })
    .unwrap_or_default()
}

/// Require a signed-in user. Pass the current path so login can return here.
pub fn require_user(
    state: &AppState,
    headers: &HeaderMap,
    next: &str,
) -> Result<User, AppError> {
    if let Some(user) = current_user(state, headers) {
        return Ok(user);
    }
    let encoded = percent_encoding::utf8_percent_encode(next, percent_encoding::NON_ALPHANUMERIC);
    let resp = redirect_response(
        &format!("/login?next={encoded}"),
        Some(("info", "Sign in to continue.")),
        Some(headers),
    );
    Err(AppError::Response(resp))
}

pub struct WsCtx {
    pub user: User,
    pub ws: Workspace,
    pub role: Role,
}

pub fn find_workspace_for_user(
    db: &Db,
    user_id: &str,
    slug: &str,
) -> rusqlite::Result<Option<(Workspace, Role)>> {
    use rusqlite::OptionalExtension;
    db.with(|c| {
        c.query_row(
            "SELECT w.id, w.name, w.slug, w.logo_url, w.plan, w.primary_domain, w.created_at, w.updated_at, m.role
             FROM workspaces w JOIN workspace_members m ON m.workspace_id = w.id
             WHERE w.slug = ?1 COLLATE NOCASE AND m.user_id = ?2",
            rusqlite::params![slug, user_id],
            |row| {
                let ws = Workspace::from_row(row)?;
                let role = crate::models::parse_role(&row.get::<_, String>("role")?);
                Ok((ws, role))
            },
        )
        .optional()
    })
}

/// Require an authenticated member of the workspace in the URL.
pub fn require_ws(
    state: &AppState,
    headers: &HeaderMap,
    slug: &str,
    next: &str,
) -> Result<WsCtx, AppError> {
    let user = require_user(state, headers, next)?;
    let found = find_workspace_for_user(&state.db, &user.id, slug)?;
    match found {
        Some((ws, role)) => Ok(WsCtx { user, ws, role }),
        None => Err(AppError::not_found(
            "This workspace doesn't exist or you don't have access to it.",
        )),
    }
}

pub fn require_manager(cx: &WsCtx) -> Result<(), AppError> {
    if cx.role.can_manage() {
        Ok(())
    } else {
        Err(AppError::forbidden(
            "You need admin or owner permissions to do that.",
        ))
    }
}

pub fn require_owner(cx: &WsCtx) -> Result<(), AppError> {
    if cx.role.is_owner() {
        Ok(())
    } else {
        Err(AppError::forbidden("Only the workspace owner can do that."))
    }
}

// ───────────────────────────── template rendering ─────────────────────────────

fn base_map(state: &AppState, headers: &HeaderMap) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("app_name".into(), json!("UniGo"));
    m.insert("app_url".into(), json!(app_url(state, headers)));
    m.insert("main_url".into(), json!(main_app_url(state, headers)));
    m.insert("default_domain".into(), json!(state.config.default_domain));
    m.insert("app_version".into(), json!(env!("CARGO_PKG_VERSION")));
    m.insert("scheme".into(), json!(scheme(headers)));
    m.insert("year".into(), json!(crate::util::dt_utc(now_ms()).format("%Y").to_string()));
    m.insert("default_plan_name".into(), json!(crate::plans::plan_name(&state.config.default_plan)));
    m
}

pub fn take_flash(headers: &HeaderMap) -> Option<Flash> {
    auth::cookie_value(headers, auth::FLASH_COOKIE).and_then(|v| auth::decode_flash(&v))
}

/// Render a complete HTML page. Adds base context, merges `extra` and consumes
/// any pending flash message.
pub fn render_full(
    state: &AppState,
    headers: &HeaderMap,
    template: &str,
    extra: Value,
) -> AppResult<Response> {
    let flash = take_flash(headers);
    let mut ctx = base_map(state, headers);
    ctx.insert("flash".into(), serde_json::to_value(&flash).unwrap_or(Value::Null));
    if let Value::Object(extra_map) = extra {
        for (k, v) in extra_map {
            ctx.insert(k, v);
        }
    }
    let body = state
        .env
        .get_template(template)
        .and_then(|t| t.render(MjValue::from(MjSerde(&Value::Object(ctx)))))
        .map_err(|e| {
            tracing::error!("Template error in {template}: {e:#}");
            AppError::internal(format!("template error: {e}"))
        })?;
    let mut resp = html_response(StatusCode::OK, body);
    if flash.is_some() {
        if let Ok(v) = HeaderValue::from_str(&auth::build_cookie(
            headers,
            auth::FLASH_COOKIE,
            "",
            0,
            true,
        )) {
            resp.headers_mut().append("set-cookie", v);
        }
    }
    Ok(resp)
}

/// Render a partial (HTMX) template without base context or flash handling.
pub fn render_partial(state: &AppState, template: &str, ctx: Value) -> AppResult<Response> {
    let body = state
        .env
        .get_template(template)
        .and_then(|t| t.render(MjValue::from(MjSerde(&ctx))))
        .map_err(|e| {
            tracing::error!("Template error in {template}: {e:#}");
            AppError::internal(format!("template error: {e}"))
        })?;
    Ok(html_response(StatusCode::OK, body))
}

/// Build the data every app-shell page needs.
pub fn app_chrome(state: &AppState, cx: &WsCtx, area: &str, page_title: &str) -> Value {
    let workspaces = user_workspaces(&state.db, &cx.user.id);
    let usage: Usage = workspace_usage(&state.db, &cx.ws.id);
    let limits = crate::plans::plan_limits(&cx.ws.plan);
    let links_pct = if limits.links > 0 {
        ((usage.links * 100) / limits.links).clamp(0, 100)
    } else {
        100
    };
    json!({
        "user": cx.user,
        "ws": cx.ws,
        "role": cx.role,
        "role_name": cx.role.as_str(),
        "workspaces": workspaces,
        "usage": usage,
        "limits": limits,
        "links_pct": links_pct,
        "plan_def": crate::plans::plan_def(&cx.ws.plan),
        "nav_area": area,
        "page_title": page_title,
        "kv": state.kv.status(),
    })
}

/// Render an app-shell page. `extra` must be a JSON object; its keys are merged
/// into the chrome context.
pub fn render_app(
    state: &AppState,
    headers: &HeaderMap,
    cx: &WsCtx,
    area: &str,
    page_title: &str,
    template: &str,
    extra: Value,
) -> AppResult<Response> {
    let mut ctx = match app_chrome(state, cx, area, page_title) {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if let Value::Object(m) = extra {
        for (k, v) in m {
            ctx.insert(k, v);
        }
    }
    render_full(state, headers, template, Value::Object(ctx))
}

/// Render an account-level page (no workspace selected).
pub fn render_account(
    state: &AppState,
    headers: &HeaderMap,
    user: &User,
    page_title: &str,
    template: &str,
    extra: Value,
) -> AppResult<Response> {
    let workspaces = user_workspaces(&state.db, &user.id);
    let mut ctx = Map::new();
    ctx.insert("user".into(), json!(user));
    ctx.insert("workspaces".into(), json!(workspaces));
    ctx.insert("nav_area".into(), json!("userSettings"));
    ctx.insert("page_title".into(), json!(page_title));
    ctx.insert("role_name".into(), json!(""));
    ctx.insert("kv".into(), json!(state.kv.status()));
    if let Value::Object(m) = extra {
        for (k, v) in m {
            ctx.insert(k, v);
        }
    }
    render_full(state, headers, template, Value::Object(ctx))
}

/// Pick the workspace a signed-in user lands on by default.
pub fn default_workspace_slug(db: &Db, user: &User) -> Option<String> {
    let list = user_workspaces(db, &user.id);
    if let Some(def) = &user.default_workspace_id {
        if let Some(found) = list.iter().find(|w| &w.id == def) {
            return Some(found.slug.clone());
        }
    }
    list.first().map(|w| w.slug.clone())
}
