//! Workspace settings: general, plan/usage, API keys and webhooks.
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use crate::db::workspace_usage;
use crate::models::{Token, Webhook, WebhookDelivery};
use crate::plans::{plan_limits, PLANS};
use crate::services::webhooks::{is_valid_trigger, webhook_from_row, WEBHOOK_TRIGGERS};
use crate::util::*;

use super::common::*;
use super::SharedState;

// ───────────────────────────── general ─────────────────────────────

pub async fn general_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings"))?;
    let extra = json!({
        "active_nav": "settings_general",
        "is_manager": cx.role.can_manage(),
        "is_owner": cx.role.is_owner(),
        "app_url": app_url(&state, &headers),
        "kv": state.kv.status(),
        "member_since": cx.ws.created_at,
        "plan_name": crate::plans::plan_name(&cx.ws.plan),
    });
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
    let mut errors: Vec<String> = Vec::new();
    if name.is_empty() || name.chars().count() > 60 {
        errors.push("Workspace name must be 1-60 characters.".into());
    }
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
                            rusqlite::params![s, cx.ws.id],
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
        let mut extra = json!({
            "active_nav": "settings_general",
            "is_manager": cx.role.can_manage(),
            "is_owner": cx.role.is_owner(),
            "app_url": app_url(&state, &headers),
            "kv": state.kv.status(),
            "member_since": cx.ws.created_at,
            "plan_name": crate::plans::plan_name(&cx.ws.plan),
            "errors": errors,
            "form_name": name,
            "form_slug": new_slug_raw,
            "form_logo": logo_url.clone().unwrap_or_default(),
        });
        if let Some(obj) = extra.as_object_mut() {
            obj.insert("ws_form".into(), json!({
                "name": name,
                "slug": new_slug_raw,
                "logo_url": logo_url.unwrap_or_default(),
            }));
        }
        return render_app(&state, &headers, &cx, "workspaceSettings", "General", "settings/general.html", extra);
    }
    state.db.with(|c| {
        c.execute(
            "UPDATE workspaces SET name = ?1, slug = ?2, logo_url = ?3, updated_at = ?4 WHERE id = ?5",
            rusqlite::params![name, new_slug, logo_url, now_ms(), cx.ws.id],
        )
    })?;
    let dest = format!("/{new_slug}/settings");
    if headers.contains_key("hx-request") {
        Ok(hx_redirect(&headers, &dest, Some(("success", "Workspace updated."))))
    } else {
        Ok(redirect_response(&dest, Some(("success", "Workspace updated.")), Some(&headers)))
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

// ───────────────────────────── billing / plan ─────────────────────────────

pub async fn billing_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/billing"))?;
    let usage = workspace_usage(&state.db, &cx.ws.id);
    let limits = plan_limits(&cx.ws.plan);
    let pct = |used: i64, limit: i64| -> i64 {
        if limit <= 0 { 100 } else { ((used * 100) / limit).clamp(0, 100) }
    };
    let usage_pcts = json!({
        "links": pct(usage.links, limits.links),
        "domains": pct(usage.domains, limits.domains),
        "tags": pct(usage.tags, limits.tags),
        "folders": pct(usage.folders, limits.folders),
        "utm_templates": pct(usage.utm_templates, limits.utm_templates),
        "members": pct(usage.members, limits.members),
    });
    let extra = json!({
        "active_nav": "settings_billing",
        "usage": usage,
        "limits": limits,
        "usage_pcts": usage_pcts,
        "plans": PLANS,
        "current_plan": cx.ws.plan,
        "is_owner": cx.role.is_owner(),
        "kv": state.kv.status(),
    });
    render_app(&state, &headers, &cx, "workspaceSettings", "Billing", "settings/billing.html", extra)
}

pub async fn billing_change_plan(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/billing"))?;
    require_owner(&cx)?;
    let plan = form.str("plan");
    if !PLANS.iter().any(|p| p.id == plan) {
        return Err(AppError::bad_request("Unknown plan."));
    }
    state.db.with(|c| {
        c.execute(
            "UPDATE workspaces SET plan = ?1, updated_at = ?2 WHERE id = ?3",
            rusqlite::params![plan, now_ms(), cx.ws.id],
        )
    })?;
    let msg = format!(
        "Workspace plan changed to {}. Self-hosted UniGo never charges you — plans only set local usage limits.",
        crate::plans::plan_name(&plan)
    );
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", &msg))
    } else {
        Ok(redirect_response(&format!("/{slug}/settings/billing"), Some(("success", &msg)), Some(&headers)))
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
            rusqlite::params![id, cx.ws.id, cx.user.id, name, hashed, partial, scopes.join(" "), expires_at, now_ms()],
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
            rusqlite::params![id, cx.ws.id],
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
            rusqlite::params![id, cx.ws.id, name, url, secret, serde_json::to_string(&triggers).unwrap_or_else(|_| "[]".into()), now],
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
            rusqlite::params![name, url, serde_json::to_string(&triggers).unwrap_or_else(|_| "[]".into()), now_ms(), id, cx.ws.id],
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
            rusqlite::params![id, cx.ws.id],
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
