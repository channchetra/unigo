//! JSON API: REST v1 (bearer tokens), QR images, metadata fetcher and
//! conversion tracking endpoints.
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use crate::dbapi::OptionalExtension;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::models::{Domain, Link, Workspace};
use crate::services::click::{record_conversion, ConversionInput};
use crate::services::qr::{
    parse_ec_level, parse_hex_color, render_png_with_style, render_svg_with_style, QrEyeStyle,
    QrModuleStyle, QrStyle,
};
use crate::util::*;

use super::analytics::{compute_analytics, AnalyticsFilter};
use super::common::*;
use super::domains::{valid_domain_name, workspace_domains_full};
use super::links::{
    create_link, get_link_by_id, invalidate_link_cache, link_event_payload, load_tags_for_link,
    query_links, update_link, workspace_folders, LinkDraft, LinkFilters, PasswordChange, PER_PAGE,
};
use super::SharedState;

pub fn json_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        body.to_string(),
    )
        .into_response()
}

pub fn api_error(status: StatusCode, code: &str, message: &str, errors: Option<Vec<String>>) -> Response {
    let mut err = json!({ "code": code, "message": message });
    if let Some(list) = errors {
        if let Some(obj) = err.as_object_mut() {
            obj.insert("errors".into(), json!(list));
        }
    }
    json_response(status, json!({ "error": err }))
}

// ───────────────────────────── REST v1 auth ─────────────────────────────

pub struct ApiAuth {
    pub token_id: String,
    pub workspace: Workspace,
    pub scopes: Vec<String>,
}

fn authenticate(state: &SharedState, headers: &HeaderMap) -> Result<ApiAuth, Response> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    let token = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .unwrap_or("");
    if token.is_empty() {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "missing_api_key",
            "Provide an API key using the Authorization: Bearer <key> header.",
            None,
        ));
    }
    let hash = sha256_hex(token.as_bytes());
    let found = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT t.id AS token_id, t.scopes AS token_scopes, t.expires_at AS token_expires_at,
                        w.id, w.name, w.slug, w.logo_url, w.primary_domain, w.created_at, w.updated_at
                 FROM tokens t JOIN workspaces w ON w.id = t.workspace_id
                 WHERE t.hashed_key = ?1",
                [&hash],
                |r| {
                    let token_id: String = r.get("token_id")?;
                    let scopes: String = r.get("token_scopes")?;
                    let expires_at: Option<i64> = r.get("token_expires_at")?;
                    let workspace = Workspace {
                        id: r.get("id")?,
                        name: r.get("name")?,
                        slug: r.get("slug")?,
                        logo_url: r.get("logo_url")?,
                        primary_domain: r.get("primary_domain")?,
                        created_at: r.get("created_at")?,
                        updated_at: r.get("updated_at")?,
                    };
                    Ok((token_id, scopes, expires_at, workspace))
                },
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some((token_id, scopes_raw, expires_at, workspace)) = found else {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "invalid_api_key",
            "The API key is invalid or has been revoked.",
            None,
        ));
    };
    if let Some(exp) = expires_at {
        if exp <= now_ms() {
            return Err(api_error(
                StatusCode::UNAUTHORIZED,
                "expired_api_key",
                "This API key has expired.",
                None,
            ));
        }
    }
    let _ = state.db.with(|c| {
        c.execute(
            "UPDATE tokens SET last_used_at = ?1 WHERE id = ?2",
            crate::dbapi::params![now_ms(), token_id],
        )
    });
    let scopes = scopes_raw.split_whitespace().map(|s| s.to_string()).collect();
    Ok(ApiAuth {
        token_id,
        workspace,
        scopes,
    })
}

fn require_scope(auth: &ApiAuth, scope: &str) -> Result<(), Response> {
    if auth.scopes.iter().any(|s| s == scope || s == "*") {
        Ok(())
    } else {
        let _ = &auth.token_id;
        Err(api_error(
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            &format!("This API key is missing the required scope: {scope}"),
            None,
        ))
    }
}

fn public_scheme(state: &SharedState) -> &'static str {
    if let Some(base) = &state.config.base_url {
        if base.starts_with("https://") {
            return "https";
        }
        return "http";
    }
    let d = &state.config.default_domain;
    if d.starts_with("localhost") || d.starts_with("127.") || d.starts_with("[::1]") {
        "http"
    } else {
        "https"
    }
}

fn api_link_json(state: &SharedState, link: &Link) -> Value {
    let tags: Vec<String> = load_tags_for_link(&state.db, &link.id)
        .into_iter()
        .map(|t| t.name)
        .collect();
    let geo: Value = link
        .geo
        .as_deref()
        .and_then(|g| serde_json::from_str(g).ok())
        .unwrap_or(Value::Null);
    let folder: Option<String> = link.folder_id.as_deref().and_then(|fid| {
        state
            .db
            .with(|c| {
                c.query_row(
                    "SELECT name FROM folders WHERE id = ?1 AND workspace_id = ?2",
                    crate::dbapi::params![fid, link.workspace_id],
                    |r| r.get(0),
                )
                .optional()
            })
            .ok()
            .flatten()
    });
    json!({
        "id": link.id,
        "domain": link.domain,
        "key": link.key,
        "shortLink": format!("{}://{}/{}", public_scheme(state), link.domain, link.key),
        "url": link.url,
        "title": link.title,
        "description": link.description,
        "image": link.image,
        "video": link.video,
        "tags": tags,
        "folderId": link.folder_id,
        "folder": folder,
        "archived": link.archived,
        "expiresAt": link.expires_at,
        "expiredUrl": link.expired_url,
        "passwordProtected": link.password_hash.is_some(),
        "splash": link.splash_override,
        "maxClicks": link.max_clicks,
        "clicks": link.clicks,
        "leads": link.leads,
        "sales": link.sales,
        "saleAmount": link.sale_amount,
        "trackConversion": link.track_conversion,
        "proxy": link.proxy,
        "rewrite": link.rewrite,
        "doIndex": link.do_index,
        "ios": link.ios,
        "android": link.android,
        "geo": geo,
        "utm_source": link.utm_source,
        "utm_medium": link.utm_medium,
        "utm_campaign": link.utm_campaign,
        "utm_term": link.utm_term,
        "utm_content": link.utm_content,
        "ref": link.ref_param,
        "comments": link.comments,
        "createdAt": link.created_at,
        "updatedAt": link.updated_at,
        "lastClickedAt": link.last_clicked_at,
    })
}

fn draft_from_link(state: &SharedState, link: &Link) -> LinkDraft {
    let tag_ids = load_tags_for_link(&state.db, &link.id)
        .into_iter()
        .map(|t| t.id)
        .collect();
    let geo: Vec<super::links::GeoRow> = link
        .geo
        .as_deref()
        .and_then(|g| serde_json::from_str::<HashMap<String, String>>(g).ok())
        .map(|m| {
            m.into_iter()
                .map(|(country, url)| super::links::GeoRow { country, url })
                .collect()
        })
        .unwrap_or_default();
    LinkDraft {
        domain: Some(link.domain.clone()),
        key: Some(link.key.clone()),
        url: link.url.clone(),
        title: link.title.clone(),
        description: link.description.clone(),
        image: link.image.clone(),
        video: link.video.clone(),
        proxy: link.proxy,
        rewrite: link.rewrite,
        expires_at: link.expires_at,
        expired_url: link.expired_url.clone(),
        password: PasswordChange::Keep,
        max_clicks: link.max_clicks,
        track_conversion: link.track_conversion,
        do_index: link.do_index,
        ios: link.ios.clone(),
        android: link.android.clone(),
        geo,
        utm_source: link.utm_source.clone(),
        utm_medium: link.utm_medium.clone(),
        utm_campaign: link.utm_campaign.clone(),
        utm_term: link.utm_term.clone(),
        utm_content: link.utm_content.clone(),
        ref_param: link.ref_param.clone(),
        comments: link.comments.clone(),
        folder_id: link.folder_id.clone(),
        tag_ids,
        new_tags: Vec::new(),
        key_rule: None,
        splash_override: link.splash_override,
    }
}

fn value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn parse_timestamp_value(v: &Value) -> Result<Option<i64>, String> {
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => {
            let num = n.as_i64().ok_or_else(|| "expiresAt must be a timestamp".to_string())?;
            // Heuristic: values below 10^11 are seconds.
            if num > 0 && num < 100_000_000_000 {
                Ok(Some(num * 1000))
            } else {
                Ok(Some(num))
            }
        }
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() {
                return Ok(None);
            }
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
                return Ok(Some(dt.timestamp_millis()));
            }
            if let Ok(num) = s.parse::<i64>() {
                if num > 100_000_000_000 {
                    return Ok(Some(num));
                }
                return Ok(Some(num * 1000));
            }
            Err("expiresAt must be an ISO 8601 date or a Unix timestamp.".into())
        }
        _ => Err("expiresAt must be an ISO 8601 date, timestamp or null.".into()),
    }
}

fn apply_json_to_draft(
    state: &SharedState,
    ws_id: &str,
    draft: &mut LinkDraft,
    obj: &Map<String, Value>,
) -> Result<(), Vec<String>> {
    let mut errors: Vec<String> = Vec::new();
    let opt_str_field = |obj: &Map<String, Value>, key: &str| -> Option<Option<String>> {
        obj.get(key).map(|v| match v {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            other => value_to_string(other),
        })
    };
    if let Some(v) = opt_str_field(obj, "url") {
        draft.url = v.unwrap_or_default();
    }
    if let Some(v) = opt_str_field(obj, "domain") {
        draft.domain = v;
    }
    if let Some(v) = opt_str_field(obj, "key") {
        draft.key = v.filter(|s| !s.trim().is_empty());
    }
    if let Some(v) = opt_str_field(obj, "title") {
        draft.title = v;
    }
    if let Some(v) = opt_str_field(obj, "description") {
        draft.description = v;
    }
    if let Some(v) = opt_str_field(obj, "image") {
        draft.image = v;
    }
    if let Some(v) = opt_str_field(obj, "video") {
        draft.video = v;
    }
    if let Some(v) = opt_str_field(obj, "expiredUrl") {
        draft.expired_url = v;
    }
    if let Some(v) = opt_str_field(obj, "ios") {
        draft.ios = v;
    }
    if let Some(v) = opt_str_field(obj, "android") {
        draft.android = v;
    }
    if let Some(v) = opt_str_field(obj, "comments") {
        draft.comments = v;
    }
    if let Some(v) = opt_str_field(obj, "folderId") {
        draft.folder_id = v.filter(|s| !s.trim().is_empty());
    } else if let Some(v) = obj.get("folder") {
        match v {
            Value::Null => draft.folder_id = None,
            Value::String(name) if name.trim().is_empty() => draft.folder_id = None,
            Value::String(name) => {
                let resolved: Option<String> = state
                    .db
                    .with(|c| {
                        c.query_row(
                            "SELECT id FROM folders WHERE workspace_id = ?1 AND name = ?2 COLLATE NOCASE",
                            crate::dbapi::params![ws_id, name.trim()],
                            |r| r.get(0),
                        )
                        .optional()
                    })
                    .ok()
                    .flatten();
                match resolved {
                    Some(id) => draft.folder_id = Some(id),
                    None => errors.push(format!("Folder not found: {}.", name.trim())),
                }
            }
            _ => errors.push("folder must be a folder name or null".into()),
        }
    }
    if let Some(v) = obj.get("splash") {
        match v {
            Value::Null => draft.splash_override = None,
            Value::Bool(b) => draft.splash_override = Some(*b),
            Value::String(s) if s.trim().is_empty() => draft.splash_override = None,
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "on" | "true" | "1" | "enable" | "enabled" => draft.splash_override = Some(true),
                "off" | "false" | "0" | "disable" | "disabled" => draft.splash_override = Some(false),
                "inherit" | "default" => draft.splash_override = None,
                _ => errors.push("splash must be a boolean, null, or 'inherit'/'on'/'off'".into()),
            },
            _ => errors.push("splash must be a boolean or null".into()),
        }
    }
    if let Some(v) = obj.get("keyRule").or_else(|| obj.get("key_rule")) {
        draft.key_rule = match v {
            Value::Null => None,
            Value::String(s) if s.trim().is_empty() => None,
            Value::String(s) => match crate::util::validate_key_rule(s) {
                Ok(rule) => Some(rule),
                Err(e) => {
                    errors.push(format!("keyRule: {e}"));
                    None
                }
            },
            _ => {
                errors.push("keyRule must be a string or null".into());
                None
            }
        };
    }
    for key in ["utm_source", "utm_medium", "utm_campaign", "utm_term", "utm_content"] {
        if let Some(v) = opt_str_field(obj, key) {
            match key {
                "utm_source" => draft.utm_source = v,
                "utm_medium" => draft.utm_medium = v,
                "utm_campaign" => draft.utm_campaign = v,
                "utm_term" => draft.utm_term = v,
                "utm_content" => draft.utm_content = v,
                _ => {}
            }
        }
    }
    if let Some(v) = opt_str_field(obj, "ref") {
        draft.ref_param = v;
    }
    if let Some(v) = obj.get("proxy").and_then(|v| v.as_bool()) {
        draft.proxy = v;
    }
    if let Some(v) = obj.get("rewrite").and_then(|v| v.as_bool()) {
        draft.rewrite = v;
    }
    if let Some(v) = obj.get("trackConversion").and_then(|v| v.as_bool()) {
        draft.track_conversion = v;
    }
    if let Some(v) = obj.get("doIndex").and_then(|v| v.as_bool()) {
        draft.do_index = v;
    }
    if let Some(v) = obj.get("maxClicks") {
        match v {
            Value::Null => draft.max_clicks = None,
            Value::Number(n) => draft.max_clicks = n.as_i64(),
            Value::String(s) if s.trim().is_empty() => draft.max_clicks = None,
            other => errors.push(format!("maxClicks must be a number or null (got {other})")),
        }
    }
    if let Some(v) = obj.get("expiresAt") {
        match parse_timestamp_value(v) {
            Ok(ts) => draft.expires_at = ts,
            Err(e) => errors.push(e),
        }
    }
    if let Some(v) = obj.get("password") {
        match v {
            Value::Null => draft.password = PasswordChange::Clear,
            Value::String(s) if s.is_empty() => draft.password = PasswordChange::Clear,
            Value::String(s) => draft.password = PasswordChange::Set(s.clone()),
            _ => errors.push("password must be a string or null".into()),
        }
    }
    if let Some(v) = obj.get("tags") {
        match v {
            Value::Null => {
                draft.tag_ids.clear();
                draft.new_tags.clear();
            }
            Value::Array(items) => {
                draft.tag_ids.clear();
                draft.new_tags = items
                    .iter()
                    .filter_map(|t| t.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            _ => errors.push("tags must be an array of tag names".into()),
        }
    }
    if let Some(v) = obj.get("geo") {
        match v {
            Value::Null => draft.geo.clear(),
            Value::Object(map) => {
                let mut rows = Vec::new();
                for (country, target) in map {
                    if let Some(url) = target.as_str() {
                        rows.push(super::links::GeoRow {
                            country: country.to_ascii_uppercase(),
                            url: url.to_string(),
                        });
                    } else {
                        errors.push(format!("geo.{country} must be a URL string"));
                    }
                }
                draft.geo = rows;
            }
            _ => errors.push("geo must be an object mapping country codes to URLs".into()),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

// ───────────────────────────── REST v1: links ─────────────────────────────

pub async fn v1_list_links(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
) -> Response {
    let auth = match authenticate(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = require_scope(&auth, "links.read") {
        return r;
    }
    let filters = LinkFilters {
        search: q_get(&q, "search").unwrap_or_default(),
        domain: q_get(&q, "domain").unwrap_or_default(),
        tag: q_get(&q, "tag").unwrap_or_default(),
        folder: q_get(&q, "folder").unwrap_or_default(),
        archived: matches!(q_get(&q, "archived").as_deref(), Some("1") | Some("true")),
        sort: q_get(&q, "sort").unwrap_or_else(|| "newest".into()),
        page: q_get(&q, "page").and_then(|v| v.parse().ok()).unwrap_or(1).max(1),
    };
    let (links, total) = query_links(&state.db, &auth.workspace.id, &filters);
    let per_page = q_get(&q, "perPage").and_then(|v| v.parse::<i64>().ok()).unwrap_or(PER_PAGE).clamp(1, 100);
    let items: Vec<Value> = links
        .iter()
        .take(per_page as usize)
        .map(|lw| api_link_json(&state, &lw.link))
        .collect();
    let mut resp = json_response(StatusCode::OK, Value::Array(items));
    if let Ok(v) = HeaderValue::from_str(&total.to_string()) {
        resp.headers_mut().insert("x-total-count", v);
    }
    resp
}

pub async fn v1_create_link(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = match authenticate(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = require_scope(&auth, "links.write") {
        return r;
    }
    let Ok(value) = serde_json::from_slice::<Value>(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "invalid_json", "Request body must be valid JSON.", None);
    };
    let Some(obj) = value.as_object() else {
        return api_error(StatusCode::BAD_REQUEST, "invalid_body", "Request body must be a JSON object.", None);
    };
    let mut draft = LinkDraft::default();
    if let Err(errors) = apply_json_to_draft(&state, &auth.workspace.id, &mut draft, obj) {
        return api_error(StatusCode::UNPROCESSABLE_ENTITY, "unprocessable_entity", "Invalid link data.", Some(errors));
    }
    if draft.url.trim().is_empty() {
        return api_error(StatusCode::UNPROCESSABLE_ENTITY, "unprocessable_entity", "Missing required field: url.", None);
    }
    match create_link(&state, &auth.workspace, "", draft) {
        Ok(link) => {
            invalidate_link_cache(&state, &link.domain, &link.key).await;
            let payload = link_event_payload(&state.db, &link);
            crate::services::webhooks::spawn_dispatch(&state, &auth.workspace.id, "link.created", payload);
            json_response(StatusCode::CREATED, api_link_json(&state, &link))
        }
        Err(errors) => api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable_entity",
            &errors.first().cloned().unwrap_or_else(|| "Could not create link.".into()),
            Some(errors),
        ),
    }
}

pub async fn v1_get_link(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let auth = match authenticate(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = require_scope(&auth, "links.read") {
        return r;
    }
    match get_link_by_id(&state.db, &auth.workspace.id, &id) {
        Some(link) => json_response(StatusCode::OK, api_link_json(&state, &link)),
        None => api_error(StatusCode::NOT_FOUND, "not_found", "Link not found.", None),
    }
}

pub async fn v1_update_link(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let auth = match authenticate(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = require_scope(&auth, "links.write") {
        return r;
    }
    let Some(existing) = get_link_by_id(&state.db, &auth.workspace.id, &id) else {
        return api_error(StatusCode::NOT_FOUND, "not_found", "Link not found.", None);
    };
    let Ok(value) = serde_json::from_slice::<Value>(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "invalid_json", "Request body must be valid JSON.", None);
    };
    let Some(obj) = value.as_object() else {
        return api_error(StatusCode::BAD_REQUEST, "invalid_body", "Request body must be a JSON object.", None);
    };
    let mut draft = draft_from_link(&state, &existing);
    if let Err(errors) = apply_json_to_draft(&state, &auth.workspace.id, &mut draft, obj) {
        return api_error(StatusCode::UNPROCESSABLE_ENTITY, "unprocessable_entity", "Invalid link data.", Some(errors));
    }
    match update_link(&state, &auth.workspace, &existing, draft) {
        Ok(link) => {
            invalidate_link_cache(&state, &existing.domain, &existing.key).await;
            invalidate_link_cache(&state, &link.domain, &link.key).await;
            let payload = link_event_payload(&state.db, &link);
            crate::services::webhooks::spawn_dispatch(&state, &auth.workspace.id, "link.updated", payload);
            json_response(StatusCode::OK, api_link_json(&state, &link))
        }
        Err(errors) => api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable_entity",
            &errors.first().cloned().unwrap_or_else(|| "Could not update link.".into()),
            Some(errors),
        ),
    }
}

pub async fn v1_delete_link(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let auth = match authenticate(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = require_scope(&auth, "links.write") {
        return r;
    }
    let Some(existing) = get_link_by_id(&state.db, &auth.workspace.id, &id) else {
        return api_error(StatusCode::NOT_FOUND, "not_found", "Link not found.", None);
    };
    let payload = link_event_payload(&state.db, &existing);
    if let Err(e) = state
        .db
        .with(|c| c.execute("DELETE FROM links WHERE id = ?1 AND workspace_id = ?2", crate::dbapi::params![id, auth.workspace.id]))
    {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", &format!("Database error: {e}"), None);
    }
    invalidate_link_cache(&state, &existing.domain, &existing.key).await;
    crate::services::webhooks::spawn_dispatch(&state, &auth.workspace.id, "link.deleted", payload);
    json_response(StatusCode::OK, json!({ "deleted": true, "id": id }))
}

// REST v1: folders

pub async fn v1_list_folders(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    let auth = match authenticate(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = require_scope(&auth, "links.read") {
        return r;
    }
    let folders = workspace_folders(&state.db, &auth.workspace.id);
    let items: Vec<Value> = folders
        .iter()
        .map(|f| {
            json!({
                "id": f.id,
                "name": f.name,
                "description": f.description,
                "linkCount": f.link_count,
                "createdAt": f.created_at,
                "updatedAt": f.updated_at,
            })
        })
        .collect();
    json_response(StatusCode::OK, Value::Array(items))
}

// ───────────────────────────── REST v1: domains ─────────────────────────────

pub async fn v1_list_domains(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    let auth = match authenticate(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = require_scope(&auth, "domains.read") {
        return r;
    }
    let domains = workspace_domains_full(&state, &auth.workspace.id);
    let items: Vec<Value> = domains
        .iter()
        .map(|d| {
            json!({
                "id": d.id,
                "slug": d.slug,
                "verified": d.verified,
                "primary": d.slug.eq_ignore_ascii_case(&auth.workspace.primary_domain),
                "notFoundUrl": d.not_found_url,
                "expiredUrl": d.expired_url,
                "linkCount": d.link_count,
                "createdAt": d.created_at,
            })
        })
        .collect();
    json_response(StatusCode::OK, Value::Array(items))
}

pub async fn v1_create_domain(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = match authenticate(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = require_scope(&auth, "domains.write") {
        return r;
    }
    let Ok(value) = serde_json::from_slice::<Value>(&body) else {
        return api_error(StatusCode::BAD_REQUEST, "invalid_json", "Request body must be valid JSON.", None);
    };
    let raw = value.get("slug").or_else(|| value.get("domain")).and_then(|v| v.as_str()).unwrap_or("");
    let domain_name = match valid_domain_name(raw) {
        Ok(d) => d,
        Err(e) => return api_error(StatusCode::UNPROCESSABLE_ENTITY, "unprocessable_entity", &e, None),
    };
    let taken: bool = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM domains WHERE slug = ?1 COLLATE NOCASE",
                [&domain_name],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n > 0)
        .unwrap_or(false);
    if taken {
        return api_error(StatusCode::CONFLICT, "domain_taken", "That domain has already been added.", None);
    }
    let id = new_id("dom");
    let token = random_token(12);
    let now = now_ms();
    let verified = state.config.auto_verify_domains;
    if let Err(e) = state.db.with(|c| {
        c.execute(
            "INSERT INTO domains (id, workspace_id, slug, verified, verification_token, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?6)",
            crate::dbapi::params![id, auth.workspace.id, domain_name, verified as i64, token, now],
        )
    }) {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", &format!("Database error: {e}"), None);
    }
    json_response(
        StatusCode::CREATED,
        json!({
            "id": id,
            "slug": domain_name,
            "verified": verified,
            "verification": {
                "txtRecord": format!("_unigo.{domain_name}"),
                "txtValue": format!("unigo-verify={token}"),
                "cnameTarget": host_without_port(&state.config.default_domain),
            },
            "createdAt": now,
        }),
    )
}

// ───────────────────────────── REST v1: analytics ─────────────────────────────

pub async fn v1_analytics(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
) -> Response {
    let auth = match authenticate(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(r) = require_scope(&auth, "analytics.read") {
        return r;
    }
    let mut filter = AnalyticsFilter::from_query(&q, "30d");
    if let Some(link_id) = q_get(&q, "linkId") {
        filter.link_id = link_id;
    }
    if let Some(interval) = q_get(&q, "interval") {
        filter.interval = interval;
    }
    let analytics = compute_analytics(&state, &auth.workspace, &filter);
    let points: Value = analytics
        .get("chart_json")
        .and_then(|v| v.as_str())
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Array(vec![]));
    let cards = analytics.get("cards").cloned().unwrap_or(Value::Array(vec![]));
    let card_rows = |title: &str| -> Value {
        cards
            .as_array()
            .and_then(|list| {
                list.iter()
                    .find(|c| c.get("title").and_then(|t| t.as_str()) == Some(title))
            })
            .and_then(|c| c.get("rows").cloned())
            .unwrap_or(Value::Array(vec![]))
    };
    json_response(
        StatusCode::OK,
        json!({
            "interval": analytics.get("interval"),
            "clicks": analytics.get("total"),
            "uniqueVisitors": analytics.get("unique"),
            "qrScans": analytics.get("qr"),
            "leads": analytics.get("leads"),
            "sales": analytics.get("sales"),
            "revenue": analytics.get("revenue"),
            "timeseries": points,
            "topLinks": card_rows("Top Links"),
            "destinations": card_rows("Destinations"),
            "referrers": card_rows("Referrers"),
            "countries": card_rows("Countries"),
            "regions": card_rows("Regions"),
            "cities": card_rows("Cities"),
            "devices": card_rows("Devices"),
            "browsers": card_rows("Browsers"),
            "os": card_rows("OS"),
            "trigger": card_rows("Trigger"),
        }),
    )
}

// ───────────────────────────── session helpers ─────────────────────────────

pub async fn metatags(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
) -> Response {
    if current_user(&state, &headers).is_none() {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized", "Sign in first.", None);
    }
    let Some(raw) = q_get(&q, "url") else {
        return api_error(StatusCode::BAD_REQUEST, "missing_url", "Pass ?url=https://example.com", None);
    };
    let url = match normalize_url(&raw) {
        Ok(u) => u,
        Err(e) => return api_error(StatusCode::BAD_REQUEST, "invalid_url", &e, None),
    };
    match crate::services::metatags::fetch_metatags(&state.http, &url).await {
        Ok(meta) => json_response(StatusCode::OK, serde_json::to_value(meta).unwrap_or(Value::Null)),
        Err(e) => api_error(StatusCode::OK, "fetch_failed", &e, None),
    }
}

// ───────────────────────────── QR codes ─────────────────────────────

fn qr_style_from_query(q: &QueryMap, size_default: u32, min: u32, max: u32) -> QrStyle {
    let dark_raw = q_get(q, "color").unwrap_or_else(|| "#000000".into());
    let dark = parse_hex_color(&dark_raw, [0, 0, 0]);
    let dark2 = q_get(q, "color2")
        .filter(|c| valid_hex_color(c))
        .map(|c| parse_hex_color(&c, [0, 0, 0]));
    let bg_raw = q_get(q, "bg").unwrap_or_else(|| "#ffffff".into());
    let transparent_bg = matches!(
        bg_raw.trim().to_ascii_lowercase().as_str(),
        "transparent" | "none"
    );
    let light = if transparent_bg {
        [255, 255, 255]
    } else {
        parse_hex_color(&bg_raw, [255, 255, 255])
    };
    let shape_raw = q_get(q, "shape")
        .or_else(|| q_get(q, "module"))
        .unwrap_or_else(|| "square".into());
    let eye_raw = q_get(q, "eye").unwrap_or_else(|| "square".into());
    let eye_color = q_get(q, "eyeColor")
        .or_else(|| q_get(q, "eye_color"))
        .filter(|c| valid_hex_color(c))
        .map(|c| parse_hex_color(&c, dark));
    let margin = q_get(q, "margin")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(4)
        .clamp(0, 8);
    let ecc = q_get(q, "ecc").unwrap_or_else(|| "m".into());
    let size = q_get(q, "size")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(size_default)
        .clamp(min, max);
    QrStyle {
        ec: parse_ec_level(&ecc),
        dark,
        dark2,
        light,
        transparent_bg,
        module: QrModuleStyle::parse(&shape_raw),
        eye: QrEyeStyle::parse(&eye_raw),
        eye_color,
        margin,
        size,
    }
}

/// Public QR preview endpoint for the link builder: render any text as a QR code.
pub async fn qr_preview(Query(q): Query<QueryMap>) -> Response {
    let Some(text) = q_get(&q, "text") else {
        return (StatusCode::BAD_REQUEST, "Missing text").into_response();
    };
    if text.len() > 2048 {
        return (StatusCode::BAD_REQUEST, "Text too long").into_response();
    }
    let style = qr_style_from_query(&q, 256, 64, 1024);
    match render_svg_with_style(&text, &style) {
        Ok(svg) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("image/svg+xml")),
                (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600")),
            ],
            svg,
        )
            .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

pub async fn qr_image(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(link_id): Path<String>,
    Query(q): Query<QueryMap>,
) -> Response {
    let link: Option<Link> = state
        .db
        .with(|c| {
            c.query_row(
                &format!("SELECT {} FROM links WHERE id = ?1", crate::models::LINK_COLUMNS),
                [&link_id],
                Link::from_row,
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some(link) = link else {
        return (StatusCode::NOT_FOUND, "QR code not found").into_response();
    };
    let data = format!("{}://{}/{}?qr=1", scheme(&headers), link.domain, link.key);
    let style = qr_style_from_query(&q, 512, 128, 2048);
    let format = q_get(&q, "format").unwrap_or_else(|| "svg".into()).to_ascii_lowercase();
    let download = matches!(q_get(&q, "download").as_deref(), Some("1") | Some("true"));
    let safe_key: String = link
        .key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let disposition = if download { "attachment" } else { "inline" };

    if format == "png" {
        match render_png_with_style(&data, &style) {
            Ok(bytes) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
                    (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600")),
                    (
                        header::CONTENT_DISPOSITION,
                        HeaderValue::from_str(&format!("{disposition}; filename=\"unigo-qr-{safe_key}.png\""))
                            .unwrap_or(HeaderValue::from_static("inline")),
                    ),
                ],
                bytes,
            )
                .into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
        }
    } else {
        match render_svg_with_style(&data, &style) {
            Ok(svg) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static("image/svg+xml")),
                    (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600")),
                    (
                        header::CONTENT_DISPOSITION,
                        HeaderValue::from_str(&format!("{disposition}; filename=\"unigo-qr-{safe_key}.svg\""))
                            .unwrap_or(HeaderValue::from_static("inline")),
                    ),
                ],
                svg,
            )
                .into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
        }
    }
}

// ───────────────────────────── conversion tracking ─────────────────────────────

fn with_cors(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    resp.headers_mut()
        .insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, POST, OPTIONS"));
    resp.headers_mut()
        .insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("content-type"));
    resp
}

pub async fn track_options() -> Response {
    with_cors(StatusCode::NO_CONTENT.into_response())
}

fn track_input(headers: &HeaderMap, q: &QueryMap, body: &[u8]) -> Map<String, Value> {
    let mut map = Map::new();
    for (k, v) in q {
        map.insert(k.clone(), Value::String(v.clone()));
    }
    if !body.is_empty() {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if content_type.contains("json") {
            if let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(body) {
                for (k, v) in obj {
                    map.insert(k, v);
                }
            }
        } else {
            for (k, v) in url::form_urlencoded::parse(body) {
                map.insert(k.into_owned(), Value::String(v.into_owned()));
            }
        }
    }
    map
}

fn field_str(map: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(v) = map.get(*key) {
            match v {
                Value::String(s) if !s.trim().is_empty() => return Some(s.trim().to_string()),
                Value::Number(n) => return Some(n.to_string()),
                _ => {}
            }
        }
    }
    None
}

fn field_i64(map: &Map<String, Value>, keys: &[&str]) -> Option<i64> {
    for key in keys {
        if let Some(v) = map.get(*key) {
            match v {
                Value::Number(n) => {
                    if let Some(i) = n.as_i64() {
                        return Some(i);
                    }
                }
                Value::String(s) => {
                    if let Ok(i) = s.trim().parse::<i64>() {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn handle_track(state: &SharedState, headers: &HeaderMap, q: &QueryMap, body: &[u8], event: &str) -> Response {
    let map = track_input(headers, q, body);
    let click_id = field_str(&map, &["click_id", "unigo_id", "clickId", "unigoId"]);
    let Some(click_id) = click_id else {
        return with_cors(api_error(
            StatusCode::BAD_REQUEST,
            "missing_click_id",
            "Pass the click id as click_id (the unigo_id value appended to your destination URL).",
            None,
        ));
    };
    let input = ConversionInput {
        click_id,
        event: event.to_string(),
        amount: field_i64(&map, &["amount", "value", "sale_amount"]),
        currency: field_str(&map, &["currency"]),
        customer_name: field_str(&map, &["customer_name", "name", "customerName"]),
        customer_email: field_str(&map, &["customer_email", "email", "customerEmail"]),
        customer_id: field_str(&map, &["customer_id", "customerId"]),
    };
    if event == "sale" && input.amount.unwrap_or(-1) < 0 {
        return with_cors(api_error(
            StatusCode::BAD_REQUEST,
            "missing_amount",
            "Sales require a non-negative amount in the smallest currency unit (e.g. cents).",
            None,
        ));
    }
    match record_conversion(state, input) {
        Ok(conv) => with_cors(json_response(
            StatusCode::CREATED,
            json!({ "ok": true, "id": conv.id, "event": conv.event, "clickId": conv.click_id }),
        )),
        Err(msg) => {
            let status = if msg.contains("No click found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            let code = if status == StatusCode::NOT_FOUND {
                "click_not_found"
            } else {
                "bad_request"
            };
            with_cors(api_error(status, code, &msg, None))
        }
    }
}

pub async fn track_lead_post(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
    body: Bytes,
) -> Response {
    handle_track(&state, &headers, &q, &body, "lead")
}

pub async fn track_lead_get(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
) -> Response {
    handle_track(&state, &headers, &q, &[], "lead")
}

pub async fn track_sale_post(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
    body: Bytes,
) -> Response {
    handle_track(&state, &headers, &q, &body, "sale")
}

pub async fn track_sale_get(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
) -> Response {
    handle_track(&state, &headers, &q, &[], "sale")
}

#[allow(dead_code)]
fn _keep(_: Method, _: Domain, _: &ApiAuth) {}
