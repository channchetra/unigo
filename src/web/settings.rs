//! Workspace settings: general, API keys and webhooks.
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};

use crate::models::{Token, Webhook, WebhookDelivery};
use crate::services::webhooks::{is_valid_trigger, webhook_from_row, WEBHOOK_TRIGGERS};
use crate::util::*;

use super::common::*;
use super::SharedState;

// ───────────────────────────── general ─────────────────────────────

fn meta_i64(state: &SharedState, key: &str) -> Option<i64> {
    state.db.meta_get(key).and_then(|v| v.parse::<i64>().ok())
}

fn general_context(state: &SharedState, headers: &HeaderMap, cx: &WsCtx) -> Value {
    let geoip_loaded = state.geoip.read().is_some();
    let geoip_summary = state
        .geoip
        .read()
        .as_ref()
        .map(|g| g.to_string())
        .unwrap_or_default();
    let backup_configured = crate::services::backup::is_configured(&state.config);
    json!({
        "active_nav": "settings_general",
        "is_manager": cx.role.can_manage(),
        "is_owner": cx.role.is_owner(),
        "app_url": app_url(state, &headers),
        "kv": state.kv.status(),
        "member_since": cx.ws.created_at,
        "key_rule": crate::db::workspace_key_rule(&state.db, &cx.ws.id).unwrap_or_default(),
        "db_mode": state.db.mode(),
        "geoip_loaded": geoip_loaded,
        "geoip_summary": geoip_summary,
        "geoip_updated_at": meta_i64(state, "geoip_updated_at"),
        "geoip_last_error": state.db.meta_get("geoip_last_error").unwrap_or_default(),
        "geoip_auto_update": state.config.geoip_auto_update,
        "geoip_update_hour_utc": state.config.geoip_update_hour_utc,
        "backup_configured": backup_configured,
        "backup_bucket": state.config.s3_bucket.clone().unwrap_or_default(),
        "backup_prefix": state.config.s3_prefix,
        "backup_auto": state.config.backup_auto && backup_configured,
        "backup_hour_utc": state.config.backup_hour_utc,
        "backup_last_at": meta_i64(state, "backup_last_at"),
        "backup_last_attempt_at": meta_i64(state, "backup_last_attempt_at"),
        "backup_last_size": meta_i64(state, "backup_last_size"),
        "backup_last_key": state.db.meta_get("backup_last_key").unwrap_or_default(),
        "backup_last_error": state.db.meta_get("backup_last_error").unwrap_or_default(),
        "splash": crate::db::workspace_splash(&state.db, &cx.ws.id),
    })
}

pub async fn general_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings"))?;
    let extra = general_context(&state, &headers, &cx);
    render_app(&state, &headers, &cx, "workspaceSettings", "General", "settings/general.html", extra)
}

pub async fn general_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings"))?;
    require_manager(&cx)?;
    let name = form.str("name").trim().to_string();
    let logo_url = form.trimmed("logo_url");
    let new_slug_raw = form.str("slug").trim().to_ascii_lowercase();
    let key_rule_raw = form.str("key_rule").trim().to_string();
    let mut errors: Vec<String> = Vec::new();
    if name.is_empty() || name.chars().count() > 60 {
        errors.push("Workspace name must be 1-60 characters.".into());
    }
    let key_rule = if key_rule_raw.is_empty() {
        None
    } else {
        match validate_key_rule(&key_rule_raw) {
            Ok(r) => Some(r),
            Err(e) => {
                errors.push(format!("Random key rule: {e}"));
                None
            }
        }
    };
    let logo_url = match logo_url {
        None => None,
        Some(v) => match normalize_url(&v) {
            Ok(u) => Some(u),
            Err(e) => {
                errors.push(format!("Logo URL: {e}"));
                None
            }
        },
    };
    let new_slug = if new_slug_raw.is_empty() || new_slug_raw == cx.ws.slug {
        cx.ws.slug.clone()
    } else {
        match normalize_workspace_slug(&new_slug_raw) {
            Ok(s) => {
                let taken: bool = state
                    .db
                    .with(|c| {
                        c.query_row(
                            "SELECT COUNT(*) FROM workspaces WHERE slug = ?1 COLLATE NOCASE AND id != ?2",
                            crate::dbapi::params![s, cx.ws.id],
                            |r| r.get::<_, i64>(0),
                        )
                    })
                    .map(|n| n > 0)
                    .unwrap_or(false);
                if taken {
                    errors.push("That workspace slug is already taken.".into());
                    cx.ws.slug.clone()
                } else {
                    s
                }
            }
            Err(e) => {
                errors.push(e);
                cx.ws.slug.clone()
            }
        }
    };
    if !errors.is_empty() {
        // Re-render the page with errors and the values the user typed.
        let mut extra = general_context(&state, &headers, &cx);
        if let Some(obj) = extra.as_object_mut() {
            obj.insert("errors".into(), json!(errors));
            obj.insert("ws_form".into(), json!({
                "name": name,
                "slug": new_slug_raw,
                "logo_url": logo_url.unwrap_or_default(),
                "key_rule": key_rule_raw,
            }));
        }
        return render_app(&state, &headers, &cx, "workspaceSettings", "General", "settings/general.html", extra);
    }
    state.db.with(|c| {
        c.execute(
            "UPDATE workspaces SET name = ?1, slug = ?2, logo_url = ?3, key_rule = ?4, updated_at = ?5 WHERE id = ?6",
            crate::dbapi::params![name, new_slug, logo_url, key_rule, now_ms(), cx.ws.id],
        )
    })?;
    let dest = format!("/{new_slug}/settings");
    if headers.contains_key("hx-request") {
        Ok(hx_redirect(&headers, &dest, Some(("success", "Workspace updated."))))
    } else {
        Ok(redirect_response(&dest, Some(("success", "Workspace updated.")), Some(&headers)))
    }
}

pub async fn splash_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings"))?;
    require_manager(&cx)?;
    let mut errors: Vec<String> = Vec::new();
    let mut splash = crate::models::WorkspaceSplash::default();
    splash.enabled = form.bool("splash_enabled");

    let title = form.str("splash_title").trim().to_string();
    if title.chars().count() > 80 {
        errors.push("Splash title must be 80 characters or fewer.".into());
    }
    splash.title = if title.is_empty() {
        crate::models::SPLASH_DEFAULT_TITLE.to_string()
    } else {
        title
    };

    let subtitle = form.str("splash_subtitle").trim().to_string();
    if subtitle.chars().count() > 300 {
        errors.push("Splash subtitle must be 300 characters or fewer.".into());
    }
    splash.subtitle = if subtitle.is_empty() {
        crate::models::SPLASH_DEFAULT_SUBTITLE.to_string()
    } else {
        subtitle
    };

    let button = form.str("splash_button_text").trim().to_string();
    if button.chars().count() > 40 {
        errors.push("Splash button text must be 40 characters or fewer.".into());
    }
    splash.button_text = if button.is_empty() {
        crate::models::SPLASH_DEFAULT_BUTTON.to_string()
    } else {
        button
    };

    let countdown_raw = form.str("splash_countdown");
    match countdown_raw.trim().parse::<i64>() {
        Ok(n) if (1..=30).contains(&n) => splash.countdown = n,
        _ => {
            splash.countdown = 4;
            errors.push("Countdown must be a whole number between 1 and 30 seconds.".into());
        }
    }

    let bg = form.str("splash_bg_color").trim().to_string();
    if valid_hex_color(&bg) {
        splash.bg_color = bg;
    } else {
        errors.push("Background color must be a hex color like #0b3a53.".into());
    }
    let accent = form.str("splash_accent_color").trim().to_string();
    if valid_hex_color(&accent) {
        splash.accent_color = accent;
    } else {
        errors.push("Accent color must be a hex color like #f5c518.".into());
    }

    let parse_opt_url = |raw: String, label: &str, errors: &mut Vec<String>| -> Option<String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        match normalize_url(raw) {
            Ok(u) => Some(u),
            Err(e) => {
                errors.push(format!("{label}: {e}"));
                None
            }
        }
    };
    splash.logo_url = parse_opt_url(
        form.str("splash_logo_url"),
        "Splash logo URL",
        &mut errors,
    );
    splash.right_logo_url = parse_opt_url(
        form.str("splash_right_logo_url"),
        "Right logo URL",
        &mut errors,
    );
    splash.bg_image_url = parse_opt_url(
        form.str("splash_bg_image_url"),
        "Splash background image URL",
        &mut errors,
    );

    if !errors.is_empty() {
        let mut extra = general_context(&state, &headers, &cx);
        if let Some(obj) = extra.as_object_mut() {
            obj.insert("errors".into(), json!(errors));
            obj.insert("splash".into(), json!(splash));
        }
        return render_app(&state, &headers, &cx, "workspaceSettings", "General", "settings/general.html", extra);
    }

    state.db.with(|c| {
        c.execute(
            "UPDATE workspaces SET splash_enabled = ?1, splash_title = ?2, splash_subtitle = ?3,
                splash_button_text = ?4, splash_countdown = ?5, splash_bg_color = ?6,
                splash_accent_color = ?7, splash_logo_url = ?8, splash_right_logo_url = ?9,
                splash_bg_image_url = ?10, updated_at = ?11 WHERE id = ?12",
            crate::dbapi::params![
                splash.enabled as i64,
                splash.title,
                splash.subtitle,
                splash.button_text,
                splash.countdown,
                splash.bg_color,
                splash.accent_color,
                splash.logo_url,
                splash.right_logo_url,
                splash.bg_image_url,
                now_ms(),
                cx.ws.id
            ],
        )
    })?;
    let msg = "Splash screen settings saved.";
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", msg))
    } else {
        Ok(redirect_response(&format!("/{slug}/settings"), Some(("success", msg)), Some(&headers)))
    }
}

pub async fn geoip_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings"))?;
    require_manager(&cx)?;
    let result = crate::services::maintenance::update_geoip(&state).await;
    let (kind, msg) = match result {
        Ok(stats) => (
            "success",
            format!(
                "GeoIP updated: {} countries, {} IPv4 + {} IPv6 prefixes.",
                stats.countries, stats.ipv4_prefixes, stats.ipv6_prefixes
            ),
        ),
        Err(e) => ("error", format!("GeoIP update failed: {e}")),
    };
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, kind, &msg))
    } else {
        Ok(redirect_response(
            &format!("/{slug}/settings"),
            Some((kind, &msg)),
            Some(&headers),
        ))
    }
}

pub async fn backup_run(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings"))?;
    require_manager(&cx)?;
    let result = crate::services::backup::run_backup(&state).await;
    let (kind, msg) = match result {
        Ok(info) => (
            "success",
            format!("Database backup uploaded: {} ({} bytes).", info.key, info.size),
        ),
        Err(e) => ("error", format!("Backup failed: {e}")),
    };
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, kind, &msg))
    } else {
        Ok(redirect_response(
            &format!("/{slug}/settings"),
            Some((kind, &msg)),
            Some(&headers),
        ))
    }
}

pub async fn workspace_delete(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings"))?;
    require_owner(&cx)?;
    let confirm = form.str("confirm_slug").trim().to_string();
    let owned_workspaces = user_workspaces(&state.db, &cx.user.id);
    if owned_workspaces.len() <= 1 {
        let msg = "You can't delete your only workspace. Create another workspace first.";
        return Ok(if headers.contains_key("hx-request") {
            hx_refresh(&headers, "error", msg)
        } else {
            redirect_response(&format!("/{slug}/settings"), Some(("error", msg)), Some(&headers))
        });
    }
    if !confirm.eq_ignore_ascii_case(&cx.ws.slug) {
        return Ok(if headers.contains_key("hx-request") {
            hx_refresh(&headers, "error", "Type the workspace slug to confirm deletion.")
        } else {
            redirect_response(
                &format!("/{slug}/settings"),
                Some(("error", "Type the workspace slug to confirm deletion.")),
                Some(&headers),
            )
        });
    }
    state
        .db
        .with(|c| c.execute("DELETE FROM workspaces WHERE id = ?1", [&cx.ws.id]))?;
    let workspaces = user_workspaces(&state.db, &cx.user.id);
    let dest = workspaces
        .first()
        .map(|w| format!("/{}/links", w.slug))
        .unwrap_or_else(|| "/".into());
    if headers.contains_key("hx-request") {
        Ok(hx_redirect(&headers, &dest, Some(("success", "Workspace deleted."))))
    } else {
        Ok(redirect_response(&dest, Some(("success", "Workspace deleted.")), Some(&headers)))
    }
}
// ───────────────────────────── API keys ─────────────────────────────

pub const ALL_SCOPES: &[(&str, &str)] = &[
    ("links.read", "Read links"),
    ("links.write", "Create, update & delete links"),
    ("domains.read", "Read domains"),
    ("domains.write", "Add & manage domains"),
    ("analytics.read", "Read analytics"),
];

fn workspace_tokens(state: &SharedState, ws_id: &str) -> Vec<Token> {
    state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT id, workspace_id, user_id, name, partial_key, scopes, expires_at, last_used_at, created_at
                 FROM tokens WHERE workspace_id = ?1 ORDER BY created_at DESC",
            )?;
            let rows = stmt.query_map([ws_id], |r| {
                let scopes: String = r.get(5)?;
                let scopes_list = scopes.split_whitespace().map(|s| s.to_string()).collect();
                Ok(Token {
                    id: r.get(0)?,
                    workspace_id: r.get(1)?,
                    user_id: r.get(2)?,
                    name: r.get(3)?,
                    partial_key: r.get(4)?,
                    scopes,
                    scopes_list,
                    expires_at: r.get(6)?,
                    last_used_at: r.get(7)?,
                    created_at: r.get(8)?,
                })
            })?;
            rows.collect()
        })
        .unwrap_or_default()
}

pub async fn tokens_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/tokens"))?;
    let tokens = workspace_tokens(&state, &cx.ws.id);
    let extra = json!({
        "active_nav": "settings_tokens",
        "tokens": tokens,
        "is_manager": cx.role.can_manage(),
        "app_url": app_url(&state, &headers),
        "scopes_all": ALL_SCOPES,
    });
    render_app(&state, &headers, &cx, "workspaceSettings", "API Keys", "settings/tokens.html", extra)
}

pub async fn api_reference_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/api"))?;
    let extra = json!({
        "active_nav": "settings_api",
        "is_manager": cx.role.can_manage(),
        "app_url": app_url(&state, &headers),
        "cname_target": host_without_port(&state.config.default_domain),
    });
    render_app(&state, &headers, &cx, "workspaceSettings", "API Reference", "settings/api_reference.html", extra)
}

pub async fn token_new_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/tokens"))?;
    require_manager(&cx)?;
    render_partial(
        &state,
        "modals/token_new.html",
        json!({
            "error": null,
            "values": { "name": "", "scopes": ["links.read", "links.write", "analytics.read"], "expiry_days": "90" },
            "scopes_all": ALL_SCOPES,
            "ws": cx.ws,
        }),
    )
}

pub async fn token_create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/tokens"))?;
    require_manager(&cx)?;
    let name = form.str("name").trim().to_string();
    let scopes: Vec<String> = form
        .all("scope")
        .into_iter()
        .filter(|s| ALL_SCOPES.iter().any(|(id, _)| id == s))
        .collect();
    let expiry_days = form.str("expiry_days");
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/token_new.html",
            json!({
                "error": msg,
                "values": { "name": name, "scopes": scopes, "expiry_days": expiry_days },
                "scopes_all": ALL_SCOPES,
                "ws": cx.ws,
            }),
        )
    };
    if name.is_empty() || name.chars().count() > 60 {
        return fail("Key name must be 1-60 characters.");
    }
    if scopes.is_empty() {
        return fail("Select at least one scope for this key.");
    }
    let expires_at: Option<i64> = match expiry_days.as_str() {
        "never" => None,
        "30" => Some(now_ms() + 30 * 86_400_000),
        "90" => Some(now_ms() + 90 * 86_400_000),
        "365" => Some(now_ms() + 365 * 86_400_000),
        _ => Some(now_ms() + 90 * 86_400_000),
    };
    let token = format!("unigo_{}", random_token(24));
    let hashed = sha256_hex(token.as_bytes());
    let partial = format!("unigo_{}…{}", &token[6..10.min(token.len())], &token[token.len().saturating_sub(4)..]);
    let id = new_id("tok");
    state.db.with(|c| {
        c.execute(
            "INSERT INTO tokens (id, workspace_id, user_id, name, hashed_key, partial_key, scopes, expires_at, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            crate::dbapi::params![id, cx.ws.id, cx.user.id, name, hashed, partial, scopes.join(" "), expires_at, now_ms()],
        )
    })?;
    render_partial(
        &state,
        "modals/token_created.html",
        json!({
            "token": token,
            "name": name,
            "app_url": app_url(&state, &headers),
            "ws_slug": cx.ws.slug,
            "ws": cx.ws,
        }),
    )
}

pub async fn token_delete(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/tokens"))?;
    require_manager(&cx)?;
    state.db.with(|c| {
        c.execute(
            "DELETE FROM tokens WHERE id = ?1 AND workspace_id = ?2",
            crate::dbapi::params![id, cx.ws.id],
        )
    })?;
    Ok(if headers.contains_key("hx-request") {
        hx_refresh(&headers, "success", "API key revoked.")
    } else {
        redirect_response(&format!("/{slug}/settings/tokens"), Some(("success", "API key revoked.")), Some(&headers))
    })
}

// ───────────────────────────── webhooks ─────────────────────────────

fn workspace_webhooks(state: &SharedState, ws_id: &str) -> Vec<Webhook> {
    state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT w.*, (SELECT COUNT(*) FROM webhook_deliveries d WHERE d.webhook_id = w.id) AS delivery_count
                 FROM webhooks w WHERE w.workspace_id = ?1 ORDER BY w.created_at DESC",
            )?;
            let rows = stmt.query_map([ws_id], webhook_from_row)?;
            rows.collect()
        })
        .unwrap_or_default()
}

fn webhook_deliveries(state: &SharedState, webhook_id: &str) -> Vec<WebhookDelivery> {
    state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT id, webhook_id, event, url, status_code, success, error, duration_ms, created_at
                 FROM webhook_deliveries WHERE webhook_id = ?1 ORDER BY created_at DESC LIMIT 6",
            )?;
            let rows = stmt.query_map([webhook_id], |r| {
                Ok(WebhookDelivery {
                    id: r.get(0)?,
                    webhook_id: r.get(1)?,
                    event: r.get(2)?,
                    url: r.get(3)?,
                    status_code: r.get(4)?,
                    success: r.get::<_, i64>(5)? != 0,
                    error: r.get(6)?,
                    duration_ms: r.get(7)?,
                    created_at: r.get(8)?,
                })
            })?;
            rows.collect()
        })
        .unwrap_or_default()
}

fn find_webhook(state: &SharedState, ws_id: &str, id: &str) -> Option<Webhook> {
    workspace_webhooks(state, ws_id).into_iter().find(|w| w.id == id)
}

pub async fn webhooks_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/webhooks"))?;
    let hooks = workspace_webhooks(&state, &cx.ws.id);
    let mut items: Vec<serde_json::Value> = Vec::new();
    for h in hooks {
        let deliveries = webhook_deliveries(&state, &h.id);
        items.push(json!({ "hook": h, "deliveries": deliveries }));
    }
    let extra = json!({
        "active_nav": "settings_webhooks",
        "webhooks": items,
        "is_manager": cx.role.can_manage(),
        "triggers_all": WEBHOOK_TRIGGERS,
        "app_url": app_url(&state, &headers),
    });
    render_app(&state, &headers, &cx, "workspaceSettings", "Webhooks", "settings/webhooks.html", extra)
}

fn webhook_values(hook: Option<&Webhook>) -> serde_json::Value {
    json!({
        "id": hook.map(|h| h.id.clone()),
        "name": hook.map(|h| h.name.clone()).unwrap_or_default(),
        "url": hook.map(|h| h.url.clone()).unwrap_or_default(),
        "triggers": hook.map(|h| h.triggers.clone()).unwrap_or_else(|| vec!["link.created".to_string()]),
    })
}

pub async fn webhook_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/webhooks"))?;
    require_manager(&cx)?;
    let existing = q_get(&q, "id").and_then(|id| find_webhook(&state, &cx.ws.id, &id));
    render_partial(
        &state,
        "modals/webhook.html",
        json!({
            "values": webhook_values(existing.as_ref()),
            "error": null,
            "is_edit": existing.is_some(),
            "triggers_all": WEBHOOK_TRIGGERS,
            "ws": cx.ws,
        }),
    )
}

fn parse_webhook_form(form: &FormData) -> (String, String, Vec<String>) {
    let name = form.str("name").trim().to_string();
    let url = form.str("url").trim().to_string();
    let triggers: Vec<String> = form
        .all("trigger")
        .into_iter()
        .filter(|t| is_valid_trigger(t))
        .collect();
    (name, url, triggers)
}

pub async fn webhook_create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/webhooks"))?;
    require_manager(&cx)?;
    let (name, url_raw, triggers) = parse_webhook_form(&form);
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/webhook.html",
            json!({
                "values": { "id": null, "name": name, "url": url_raw, "triggers": triggers },
                "error": msg, "is_edit": false, "triggers_all": WEBHOOK_TRIGGERS, "ws": cx.ws,
            }),
        )
    };
    if name.is_empty() || name.chars().count() > 60 {
        return fail("Webhook name must be 1-60 characters.");
    }
    let url = match normalize_url(&url_raw) {
        Ok(u) => u,
        Err(e) => return fail(&e),
    };
    if triggers.is_empty() {
        return fail("Choose at least one event trigger.");
    }
    let id = new_id("whk");
    let secret = format!("whsec_{}", random_token(24));
    let now = now_ms();
    state.db.with(|c| {
        c.execute(
            "INSERT INTO webhooks (id, workspace_id, name, url, secret, triggers, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?7)",
            crate::dbapi::params![id, cx.ws.id, name, url, secret, serde_json::to_string(&triggers).unwrap_or_else(|_| "[]".into()), now],
        )
    })?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "Webhook created."))
    } else {
        Ok(redirect_response(&format!("/{slug}/settings/webhooks"), Some(("success", "Webhook created.")), Some(&headers)))
    }
}

pub async fn webhook_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/webhooks"))?;
    require_manager(&cx)?;
    let Some(existing) = find_webhook(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That webhook doesn't exist."));
    };
    let (name, url_raw, triggers) = parse_webhook_form(&form);
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/webhook.html",
            json!({
                "values": { "id": existing.id, "name": name, "url": url_raw, "triggers": triggers },
                "error": msg, "is_edit": true, "triggers_all": WEBHOOK_TRIGGERS, "ws": cx.ws,
            }),
        )
    };
    if name.is_empty() || name.chars().count() > 60 {
        return fail("Webhook name must be 1-60 characters.");
    }
    let url = match normalize_url(&url_raw) {
        Ok(u) => u,
        Err(e) => return fail(&e),
    };
    if triggers.is_empty() {
        return fail("Choose at least one event trigger.");
    }
    state.db.with(|c| {
        c.execute(
            "UPDATE webhooks SET name=?1, url=?2, triggers=?3, disabled_at=NULL, consecutive_failures=0, updated_at=?4
             WHERE id=?5 AND workspace_id=?6",
            crate::dbapi::params![name, url, serde_json::to_string(&triggers).unwrap_or_else(|_| "[]".into()), now_ms(), id, cx.ws.id],
        )
    })?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "Webhook updated and re-enabled."))
    } else {
        Ok(redirect_response(&format!("/{slug}/settings/webhooks"), Some(("success", "Webhook updated.")), Some(&headers)))
    }
}

pub async fn webhook_delete(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/webhooks"))?;
    require_manager(&cx)?;
    state.db.with(|c| {
        c.execute(
            "DELETE FROM webhooks WHERE id = ?1 AND workspace_id = ?2",
            crate::dbapi::params![id, cx.ws.id],
        )
    })?;
    Ok(if headers.contains_key("hx-request") {
        hx_refresh(&headers, "success", "Webhook deleted.")
    } else {
        redirect_response(&format!("/{slug}/settings/webhooks"), Some(("success", "Webhook deleted.")), Some(&headers))
    })
}

pub async fn webhook_test(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/webhooks"))?;
    require_manager(&cx)?;
    let Some(hook) = find_webhook(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That webhook doesn't exist."));
    };
    crate::services::webhooks::send_test(&state, &hook).await;
    let msg = "Test event sent. Check the delivery log below in a moment.";
    Ok(if headers.contains_key("hx-request") {
        hx_refresh(&headers, "success", msg)
    } else {
        redirect_response(&format!("/{slug}/settings/webhooks"), Some(("success", msg)), Some(&headers))
    })
}
