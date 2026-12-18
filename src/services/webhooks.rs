//! Outbound webhooks with HMAC-SHA256 signatures and delivery logging.
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::models::{Link, Webhook};
use crate::util::{hmac_sha256_hex, new_id, now_ms};
use crate::web::AppState;

pub const WEBHOOK_TRIGGERS: &[(&str, &str)] = &[
    ("link.created", "Link created"),
    ("link.updated", "Link updated"),
    ("link.deleted", "Link deleted"),
    ("link.clicked", "Link clicked"),
    ("lead.created", "Lead created"),
    ("sale.created", "Sale created"),
];

pub fn is_valid_trigger(t: &str) -> bool {
    WEBHOOK_TRIGGERS.iter().any(|(id, _)| *id == t)
}

pub fn webhook_from_row(row: &crate::dbapi::Row) -> crate::dbapi::Result<Webhook> {
    let triggers_raw: String = row.get("triggers")?;
    let triggers: Vec<String> = serde_json::from_str(&triggers_raw).unwrap_or_default();
    Ok(Webhook {
        id: row.get("id")?,
        workspace_id: row.get("workspace_id")?,
        name: row.get("name")?,
        url: row.get("url")?,
        secret: row.get("secret")?,
        triggers,
        disabled_at: row.get("disabled_at")?,
        consecutive_failures: row.get("consecutive_failures")?,
        last_failed_at: row.get("last_failed_at")?,
        last_status: row.get("last_status")?,
        last_delivery_at: row.get("last_delivery_at")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        delivery_count: row.get::<_, Option<i64>>("delivery_count")?.unwrap_or(0),
    })
}

pub fn webhook_subscribed(w: &Webhook, event: &str) -> bool {
    w.triggers.iter().any(|t| t == event || t == "*")
}

/// Deliver a test event to a single webhook (used by the "Send test" button).
pub async fn send_test(state: &std::sync::Arc<AppState>, hook: &Webhook) {
    let data = json!({
        "message": "This is a test event from UniGo.",
        "workspaceId": hook.workspace_id,
    });
    deliver(state, hook, "test", &data).await;
}

pub fn link_payload(link: &Link) -> Value {
    json!({
        "id": link.id,
        "domain": link.domain,
        "key": link.key,
        "url": link.url,
        "shortLink": format!("{}/{}", link.domain, link.key),
        "title": link.title,
        "description": link.description,
        "tags": [],
        "clicks": link.clicks,
        "archived": link.archived,
        "expiresAt": link.expires_at,
        "createdAt": link.created_at,
        "updatedAt": link.updated_at,
    })
}

/// Fire-and-forget: deliver `event` to every subscribed webhook of a workspace.
pub fn spawn_dispatch(state: &Arc<AppState>, workspace_id: &str, event: &str, data: Value) {
    let hooks: Vec<Webhook> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT w.*, (SELECT COUNT(*) FROM webhook_deliveries d WHERE d.webhook_id = w.id) AS delivery_count
                 FROM webhooks w WHERE w.workspace_id = ?1 AND w.disabled_at IS NULL",
            )?;
            let rows = stmt.query_map([workspace_id], webhook_from_row)?;
            rows.collect::<crate::dbapi::Result<Vec<_>>>()
        })
        .unwrap_or_default();

    for hook in hooks {
        if !webhook_subscribed(&hook, event) {
            continue;
        }
        let state = state.clone();
        let data = data.clone();
        let event = event.to_string();
        tokio::spawn(async move {
            deliver(&state, &hook, &event, &data).await;
        });
    }
}

async fn deliver(state: &AppState, hook: &Webhook, event: &str, data: &Value) {
    let delivery_id = new_id("whd");
    let created_at = now_ms();
    let payload = json!({
        "id": delivery_id,
        "event": event,
        "createdAt": created_at,
        "data": data,
    });
    let body = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
    let signature = hmac_sha256_hex(&hook.secret, body.as_bytes());

    let started = Instant::now();
    let result = state
        .http
        .post(&hook.url)
        .timeout(Duration::from_secs(8))
        .header("content-type", "application/json")
        .header("user-agent", "UniGo-Webhooks/1.0")
        .header("x-unigo-event", event)
        .header("x-unigo-delivery", &delivery_id)
        .header("x-unigo-signature", format!("sha256={signature}"))
        .body(body)
        .send()
        .await;
    let duration_ms = started.elapsed().as_millis() as i64;

    let (status_code, success, error): (Option<i64>, bool, Option<String>) = match result {
        Ok(resp) => {
            let status = resp.status().as_u16() as i64;
            (Some(status), (200..300).contains(&status), None)
        }
        Err(e) => (None, false, Some(format!("{e}"))),
    };

    let _ = state.db.with(|c| {
        c.execute(
            "INSERT INTO webhook_deliveries (id, webhook_id, event, url, status_code, success, error, duration_ms, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            crate::dbapi::params![
                delivery_id,
                hook.id,
                event,
                hook.url,
                status_code,
                success as i64,
                error,
                duration_ms,
                created_at
            ],
        )?;
        if success {
            c.execute(
                "UPDATE webhooks SET last_status = ?1, last_delivery_at = ?2, consecutive_failures = 0 WHERE id = ?3",
                crate::dbapi::params![status_code, created_at, hook.id],
            )?;
        } else {
            c.execute(
                "UPDATE webhooks SET last_status = ?1, last_delivery_at = ?2, last_failed_at = ?2,
                 consecutive_failures = consecutive_failures + 1,
                 disabled_at = CASE WHEN consecutive_failures + 1 >= 15 THEN ?2 ELSE disabled_at END
                 WHERE id = ?3",
                crate::dbapi::params![status_code, created_at, hook.id],
            )?;
        }
        Ok(())
    });
}
