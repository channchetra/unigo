//! Click ingestion. Redirects update the link's atomic click counter in SQLite
//! immediately, then push rich click events onto a Valkey queue. A background
//! flusher batch-writes them into SQLite (falling back to a direct insert when
//! Valkey isn't configured).
use std::sync::Arc;
use std::time::Duration;

use crate::db::Db;
use crate::models::{ClickEvent, Conversion};
use crate::util::{new_id, now_ms};
use crate::web::AppState;

pub const CLICK_QUEUE: &str = "unigo:clicks";

pub fn insert_click(db: &Db, ev: &ClickEvent) -> crate::dbapi::Result<()> {
    db.with(|c| insert_click_conn(c, ev))
}

fn insert_click_conn<C: crate::dbapi::SqlClient>(c: &C, ev: &ClickEvent) -> crate::dbapi::Result<()> {
    c.raw_client().execute(
        "INSERT OR IGNORE INTO clicks (
            click_id, workspace_id, link_id, domain, key, url, timestamp, identity_hash,
            ip, ip_hash, country, region, city, continent, latitude, longitude,
            device, device_vendor, device_model, browser, browser_version, os, os_version,
            referer, referer_url, ua, bot, qr, trigger
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29)",
        crate::dbapi::params![
            ev.click_id,
            ev.workspace_id,
            ev.link_id,
            ev.domain,
            ev.key,
            ev.url,
            ev.timestamp,
            ev.identity_hash,
            ev.ip,
            ev.ip_hash,
            ev.country,
            ev.region,
            ev.city,
            ev.continent,
            ev.latitude,
            ev.longitude,
            ev.device,
            ev.device_vendor,
            ev.device_model,
            ev.browser,
            ev.browser_version,
            ev.os,
            ev.os_version,
            ev.referer,
            ev.referer_url,
            ev.ua,
            ev.bot as i64,
            ev.qr as i64,
            ev.trigger,
        ],
    )?;
    Ok(())
}

/// Store a click event: through the Valkey ingestion queue when available,
/// otherwise straight into SQLite.
pub async fn enqueue_or_insert(state: &AppState, ev: &ClickEvent) {
    match serde_json::to_string(ev) {
        Ok(json) => {
            if !state.kv.push_queue(CLICK_QUEUE, json).await {
                if let Err(e) = insert_click(&state.db, ev) {
                    tracing::error!("Failed to insert click event: {e}");
                }
            }
        }
        Err(e) => tracing::error!("Failed to serialize click event: {e}"),
    }
}

/// Drain the Valkey click queue into SQLite. Returns the number of events stored.
pub async fn flush_clicks(state: &AppState) -> usize {
    let mut total = 0;
    loop {
        let batch = state.kv.pop_queue(CLICK_QUEUE, 500).await;
        if batch.is_empty() {
            break;
        }
        let mut events = Vec::with_capacity(batch.len());
        for raw in &batch {
            match serde_json::from_str::<ClickEvent>(raw) {
                Ok(ev) => events.push(ev),
                Err(e) => tracing::warn!("Dropping malformed click event: {e}"),
            }
        }
        if events.is_empty() {
            continue;
        }
        let result = state.db.tx(|tx| {
            for ev in &events {
                insert_click_conn(tx, ev)?;
            }
            Ok(())
        });
        match result {
            Ok(_) => {
                total += events.len();
                if batch.len() < 500 {
                    break;
                }
            }
            Err(e) => {
                tracing::error!("Click flush failed ({e}); re-queueing {} events", batch.len());
                state.kv.requeue(CLICK_QUEUE, &batch).await;
                break;
            }
        }
    }
    total
}

/// Spawn the background click flusher and periodic maintenance.
pub fn spawn_flusher(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(600));
        let mut last_cleanup = 0i64;
        loop {
            ticker.tick().await;
            let _ = flush_clicks(&state).await;
            let now = now_ms();
            if now - last_cleanup > 30 * 60 * 1000 {
                last_cleanup = now;
                let _ = state
                    .db
                    .with(|c| c.execute("DELETE FROM sessions WHERE expires_at < ?1", [now]));
                let _ = state.db.with(|c| {
                    c.execute(
                        "DELETE FROM webhook_deliveries WHERE created_at < ?1",
                        [now - 30 * 24 * 3600 * 1000],
                    )
                });
            }
        }
    });
}

// ───────────────────────────── conversions ─────────────────────────────

pub struct ConversionInput {
    pub click_id: String,
    pub event: String, // lead | sale
    pub amount: Option<i64>,
    pub currency: Option<String>,
    pub customer_name: Option<String>,
    pub customer_email: Option<String>,
    pub customer_id: Option<String>,
}

/// Record a lead or sale attributed to a click (`unigo_id` passed to the
/// destination URL). Returns the stored conversion.
pub fn record_conversion(state: &Arc<AppState>, input: ConversionInput) -> Result<Conversion, String> {
    let event = input.event.trim().to_ascii_lowercase();
    if event != "lead" && event != "sale" {
        return Err("event must be 'lead' or 'sale'".into());
    }
    let click_id = input.click_id.trim().to_string();
    if click_id.is_empty() {
        return Err("click_id is required".into());
    }
    let now = now_ms();
    let amount = if event == "sale" {
        input.amount.unwrap_or(0).max(0)
    } else {
        0
    };
    let currency = input
        .currency
        .unwrap_or_else(|| "USD".into())
        .to_ascii_uppercase();
    let currency: String = currency.chars().take(3).collect();

    let conv_id = new_id("con");
    let stored = state.db.tx(|tx| {
        // Look up the click to attribute the conversion.
        let click: Option<(String, String, Option<String>, String, Option<String>)> = tx
            .query_row(
                "SELECT workspace_id, link_id, url, COALESCE(country, 'Unknown'), referer FROM clicks WHERE click_id = ?1",
                [&click_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .ok();
        let Some((workspace_id, link_id, _url, country, _referer)) = click else {
            return Ok(None);
        };
        tx.execute(
            "INSERT INTO conversions (id, workspace_id, link_id, click_id, event, customer_name, customer_email, customer_id, amount, currency, country, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            crate::dbapi::params![
                conv_id,
                workspace_id,
                link_id,
                click_id,
                event,
                input.customer_name,
                input.customer_email,
                input.customer_id,
                amount,
                currency,
                country,
                now
            ],
        )?;
        if event == "lead" {
            tx.execute(
                "UPDATE links SET leads = leads + 1 WHERE id = ?1",
                [&link_id],
            )?;
        } else {
            tx.execute(
                "UPDATE links SET sales = sales + 1, sale_amount = sale_amount + ?1 WHERE id = ?2",
                crate::dbapi::params![amount, link_id],
            )?;
        }
        let (link_domain, link_key, link_title, link_url): (Option<String>, Option<String>, Option<String>, Option<String>) = tx
            .query_row(
                "SELECT domain, key, title, url FROM links WHERE id = ?1",
                [&link_id],
                |r| Ok((Some(r.get(0)?), Some(r.get(1)?), r.get(2)?, Some(r.get(3)?))),
            )
            .unwrap_or((None, None, None, None));
        Ok(Some((
            workspace_id,
            Conversion {
                id: conv_id,
                workspace_id: String::new(),
                link_id: Some(link_id),
                click_id: Some(click_id.clone()),
                event,
                customer_name: input.customer_name,
                customer_email: input.customer_email,
                customer_id: input.customer_id,
                amount,
                currency,
                country: Some(country),
                created_at: now,
                link_domain,
                link_key,
            },
            link_title,
            link_url,
        )))
    });

    match stored {
        Ok(Some((workspace_id, mut conv, link_title, link_url))) => {
            conv.workspace_id = workspace_id.clone();
            let event_name = if conv.event == "lead" {
                "lead.created"
            } else {
                "sale.created"
            };
            let data = serde_json::json!({
                "conversion": {
                    "id": conv.id,
                    "event": conv.event,
                    "clickId": click_id,
                    "customerName": conv.customer_name,
                    "customerEmail": conv.customer_email,
                    "amount": conv.amount,
                    "currency": conv.currency,
                    "createdAt": conv.created_at,
                },
                "link": {
                    "id": conv.link_id,
                    "domain": conv.link_domain,
                    "key": conv.link_key,
                    "title": link_title,
                    "url": link_url,
                }
            });
            crate::services::webhooks::spawn_dispatch(state, &workspace_id, event_name, data);
            Ok(conv)
        }
        Ok(None) => Err("No click found for that click_id.".into()),
        Err(e) => {
            tracing::error!("Failed to record conversion: {e}");
            Err("Failed to record conversion.".into())
        }
    }
}
