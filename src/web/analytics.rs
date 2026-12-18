//! Analytics: dashboards, breakdowns, events, customers and CSV exports.
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Datelike;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::countries::country_name;
use crate::models::{ClickRow, Conversion};
use crate::util::*;

use super::common::*;
use super::links::{
    get_link_by_domain_key, load_tags_for_link, workspace_domains, workspace_folders,
    workspace_tags,
};
use super::public::url_encode;
use super::SharedState;

// ───────────────────────────── filter ─────────────────────────────

#[derive(Debug, Clone, Default, Serialize)]
pub struct AnalyticsFilter {
    pub interval: String,
    pub from: String,
    pub to: String,
    pub domain: String,
    pub link_id: String,
    pub tag: String,
    pub folder: String,
    pub country: String,
    pub city: String,
    pub region: String,
    pub device: String,
    pub browser: String,
    pub os: String,
    pub referrer: String,
    pub trigger: String,
    /// Number of active filter values (serialized for templates).
    pub active_count: usize,
}

impl AnalyticsFilter {
    pub fn from_query(q: &QueryMap, default_interval: &str) -> Self {
        let mut f = AnalyticsFilter {
            interval: q_get(q, "interval").unwrap_or_else(|| default_interval.to_string()),
            from: q_get(q, "from").unwrap_or_default(),
            to: q_get(q, "to").unwrap_or_default(),
            domain: q_get(q, "domain").unwrap_or_default(),
            link_id: q_get(q, "link_id").unwrap_or_default(),
            tag: q_get(q, "tag").unwrap_or_default(),
            folder: q_get(q, "folder").unwrap_or_default(),
            country: q_get(q, "country").unwrap_or_default(),
            city: q_get(q, "city").unwrap_or_default(),
            region: q_get(q, "region").unwrap_or_default(),
            device: q_get(q, "device").unwrap_or_default(),
            browser: q_get(q, "browser").unwrap_or_default(),
            os: q_get(q, "os").unwrap_or_default(),
            referrer: q_get(q, "referrer").unwrap_or_default(),
            trigger: q_get(q, "trigger").unwrap_or_default(),
            active_count: 0,
        };
        f.active_count = [
            &f.domain, &f.link_id, &f.tag, &f.folder, &f.country, &f.city, &f.region,
            &f.device, &f.browser, &f.os, &f.referrer, &f.trigger, &f.from, &f.to,
        ]
        .iter()
        .filter(|v| !v.is_empty())
        .count();
        f
    }

    pub fn to_query_pairs(&self, include_interval: bool) -> Vec<(String, String)> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        if include_interval && !self.interval.is_empty() {
            pairs.push(("interval".into(), self.interval.clone()));
        }
        for (k, v) in [
            ("from", &self.from),
            ("to", &self.to),
            ("domain", &self.domain),
            ("link_id", &self.link_id),
            ("tag", &self.tag),
            ("folder", &self.folder),
            ("country", &self.country),
            ("city", &self.city),
            ("region", &self.region),
            ("device", &self.device),
            ("browser", &self.browser),
            ("os", &self.os),
            ("referrer", &self.referrer),
            ("trigger", &self.trigger),
        ] {
            if !v.is_empty() {
                pairs.push((k.to_string(), v.clone()));
            }
        }
        pairs
    }

    pub fn query_string(&self, include_interval: bool) -> String {
        let pairs = self.to_query_pairs(include_interval);
        if pairs.is_empty() {
            return String::new();
        }
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in pairs {
            ser.append_pair(&k, &v);
        }
        format!("?{}", ser.finish())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bucket {
    Hour,
    Day,
    Month,
}

struct TimeRange {
    start: i64,
    end: i64,
    bucket: Bucket,
    interval: String,
}

fn resolve_range(state: &SharedState, ws_id: &str, f: &AnalyticsFilter) -> TimeRange {
    let now = now_ms();
    // Custom date range takes precedence when valid.
    if let (Some(from_ms), Some(to_ms)) = (parse_date_input(&f.from), parse_date_input(&f.to)) {
        let start = from_ms.min(to_ms);
        let end = to_ms.max(from_ms) + 86_400_000;
        let bucket = if end - start <= 48 * 3600 * 1000 {
            Bucket::Hour
        } else {
            Bucket::Day
        };
        return TimeRange {
            start,
            end,
            bucket,
            interval: "custom".into(),
        };
    }
    let (start, bucket, interval) = match f.interval.as_str() {
        "24h" => (now - 24 * 3600 * 1000, Bucket::Hour, "24h"),
        "7d" => (now - 7 * 86_400_000, Bucket::Day, "7d"),
        "90d" => (now - 90 * 86_400_000, Bucket::Day, "90d"),
        "1y" => (now - 365 * 86_400_000, Bucket::Month, "1y"),
        "all" => {
            let earliest: Option<i64> = state
                .db
                .with(|c| {
                    c.query_row(
                        "SELECT MIN(timestamp) FROM clicks WHERE workspace_id = ?1",
                        [ws_id],
                        |r| r.get(0),
                    )
                })
                .ok()
                .flatten();
            match earliest {
                Some(e) if now - e > 120 * 86_400_000 => {
                    let min_start = add_months_utc(now, -60);
                    (e.max(min_start), Bucket::Month, "all")
                }
                Some(e) if now - e > 48 * 3600 * 1000 => (e, Bucket::Day, "all"),
                Some(e) => (e, Bucket::Hour, "all"),
                None => (now - 30 * 86_400_000, Bucket::Day, "all"),
            }
        }
        _ => (now - 30 * 86_400_000, Bucket::Day, "30d"),
    };
    TimeRange {
        start,
        end: now + 1,
        bucket,
        interval: interval.to_string(),
    }
}

/// Build the SQL WHERE clause and params for click filters on alias `c`.
fn click_where(f: &AnalyticsFilter, ws_id: &str, start: i64, end: i64) -> (String, Vec<crate::dbapi::types::Value>) {
    let mut sql = String::from("c.workspace_id = ? AND c.timestamp >= ? AND c.timestamp < ?");
    let mut params: Vec<crate::dbapi::types::Value> = vec![
        ws_id.to_string().into(),
        start.into(),
        end.into(),
    ];
    let eq = |col: &str, val: &str, sql: &mut String, params: &mut Vec<crate::dbapi::types::Value>| {
        if !val.is_empty() {
            sql.push_str(&format!(" AND {col} = ?"));
            params.push(val.to_string().into());
        }
    };
    eq("c.domain", &f.domain, &mut sql, &mut params);
    eq("c.link_id", &f.link_id, &mut sql, &mut params);
    eq("c.country", &f.country, &mut sql, &mut params);
    eq("c.city", &f.city, &mut sql, &mut params);
    eq("c.region", &f.region, &mut sql, &mut params);
    eq("c.device", &f.device, &mut sql, &mut params);
    eq("c.browser", &f.browser, &mut sql, &mut params);
    eq("c.os", &f.os, &mut sql, &mut params);
    eq("c.referer", &f.referrer, &mut sql, &mut params);
    eq("c.trigger", &f.trigger, &mut sql, &mut params);
    if !f.tag.is_empty() {
        sql.push_str(" AND c.link_id IN (SELECT lt.link_id FROM link_tags lt WHERE lt.tag_id = ?)");
        params.push(f.tag.clone().into());
    }
    if !f.folder.is_empty() {
        sql.push_str(" AND c.link_id IN (SELECT l.id FROM links l WHERE l.folder_id = ? AND l.workspace_id = ?)");
        params.push(f.folder.clone().into());
        params.push(ws_id.to_string().into());
    }
    (sql, params)
}

fn count_clicks(state: &SharedState, ws_id: &str, f: &AnalyticsFilter, start: i64, end: i64) -> i64 {
    let (sql, params) = click_where(f, ws_id, start, end);
    state
        .db
        .with(|c| {
            c.query_row(
                &format!("SELECT COUNT(*) FROM clicks c WHERE {sql}"),
                crate::dbapi::params_from_iter(params.iter()),
                |r| r.get(0),
            )
        })
        .unwrap_or(0)
}

fn bucket_start_ms(ms: i64, bucket: Bucket) -> i64 {
    match bucket {
        Bucket::Hour => ms.div_euclid(3_600_000) * 3_600_000,
        Bucket::Day => ms.div_euclid(86_400_000) * 86_400_000,
        Bucket::Month => start_of_utc_month(ms),
    }
}

fn next_bucket(ms: i64, bucket: Bucket) -> i64 {
    match bucket {
        Bucket::Hour => ms + 3_600_000,
        Bucket::Day => ms + 86_400_000,
        Bucket::Month => add_months_utc(ms, 1),
    }
}

fn bucket_label(ms: i64, bucket: Bucket) -> (String, String) {
    let d = dt_utc(ms);
    match bucket {
        Bucket::Hour => (
            d.format("%H:00").to_string(),
            d.format("%b %-d, %H:00 UTC").to_string(),
        ),
        Bucket::Day => (
            d.format("%b %-d").to_string(),
            d.format("%A, %b %-d, %Y").to_string(),
        ),
        Bucket::Month => {
            let label = if d.year() == dt_utc(now_ms()).year() {
                d.format("%b").to_string()
            } else {
                d.format("%b %y").to_string()
            };
            (label, d.format("%B %Y").to_string())
        }
    }
}

fn timeseries(
    state: &SharedState,
    ws_id: &str,
    f: &AnalyticsFilter,
    range: &TimeRange,
) -> (Vec<(i64, i64)>, Vec<Value>) {
    let (where_sql, params) = click_where(f, ws_id, range.start, range.end);
    let mut counts: HashMap<i64, i64> = HashMap::new();
    match range.bucket {
        Bucket::Hour | Bucket::Day => {
            let div = if range.bucket == Bucket::Hour { 3_600_000i64 } else { 86_400_000i64 };
            let _ = state.db.with(|c| {
                let mut stmt = c.prepare(&format!(
                    "SELECT (c.timestamp / {div}) * {div} AS b, COUNT(*) FROM clicks c WHERE {where_sql} GROUP BY b"
                ))?;
                let rows = stmt.query_map(crate::dbapi::params_from_iter(params.iter()), |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                })?;
                for row in rows.flatten() {
                    counts.insert(row.0, row.1);
                }
                Ok(())
            });
        }
        Bucket::Month => {
            let _ = state.db.with(|c| {
                let mut stmt = c.prepare(&format!(
                    "SELECT strftime('%Y-%m', c.timestamp / 1000, 'unixepoch') AS b, COUNT(*) FROM clicks c WHERE {where_sql} GROUP BY b"
                ))?;
                let rows = stmt.query_map(crate::dbapi::params_from_iter(params.iter()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })?;
                for (key, cnt) in rows.flatten() {
                    let mut parts = key.split('-');
                    let year: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(1970);
                    let month: u32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(1);
                    if let Some(dt) = chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, year, month, 1, 0, 0, 0).single() {
                        counts.insert(dt.timestamp_millis(), cnt);
                    }
                }
                Ok(())
            });
        }
    }

    // Fill every bucket in range (capped to keep payloads bounded).
    let max_buckets = match range.bucket {
        Bucket::Hour => 24 * 14,
        Bucket::Day => 370,
        Bucket::Month => 120,
    };
    let mut starts: Vec<i64> = Vec::new();
    let mut b = bucket_start_ms(range.start, range.bucket);
    while b < range.end && starts.len() < max_buckets {
        starts.push(b);
        b = next_bucket(b, range.bucket);
    }
    if starts.is_empty() {
        starts.push(bucket_start_ms(range.start, range.bucket));
    }
    let raw: Vec<(i64, i64)> = starts.iter().map(|s| (*s, counts.get(s).copied().unwrap_or(0))).collect();
    let points: Vec<Value> = raw
        .iter()
        .map(|(ms, v)| {
            let (label, full) = bucket_label(*ms, range.bucket);
            json!({ "label": label, "full": full, "value": v })
        })
        .collect();
    (raw, points)
}

fn breakdown(
    state: &SharedState,
    ws_id: &str,
    f: &AnalyticsFilter,
    start: i64,
    end: i64,
    col_expr: &str,
    total: i64,
    transform: impl Fn(&str) -> (String, Option<String>, Option<String>, Option<String>),
) -> Vec<Value> {
    let (where_sql, params) = click_where(f, ws_id, start, end);
    let rows: Vec<(String, i64)> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT COALESCE({col_expr}, 'Unknown') AS k, COUNT(*) AS cnt FROM clicks c WHERE {where_sql} GROUP BY k ORDER BY cnt DESC LIMIT 50"
            ))?;
            let mapped = stmt.query_map(crate::dbapi::params_from_iter(params.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?;
            mapped.collect()
        })
        .unwrap_or_default();
    rows.into_iter()
        .filter(|(k, _)| !k.is_empty())
        .map(|(key, value)| {
            let (label, code, icon, href) = transform(&key);
            let pct = if total > 0 {
                ((value as f64 / total as f64) * 1000.0).round() / 10.0
            } else {
                0.0
            };
            json!({
                "key": key,
                "label": label,
                "value": value,
                "pct": pct,
                "code": code,
                "icon": icon,
                "href": href,
            })
        })
        .collect()
}

fn top_links_breakdown(
    state: &SharedState,
    ws_id: &str,
    ws_slug: &str,
    f: &AnalyticsFilter,
    start: i64,
    end: i64,
    total: i64,
) -> Vec<Value> {
    let (where_sql, params) = click_where(f, ws_id, start, end);
    let rows: Vec<(String, String, String, Option<String>, i64)> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT c.link_id, COALESCE(l.domain, c.domain), COALESCE(l.key, c.key), l.title, COUNT(*) AS cnt
                 FROM clicks c LEFT JOIN links l ON l.id = c.link_id
                 WHERE {where_sql} GROUP BY c.link_id ORDER BY cnt DESC LIMIT 50"
            ))?;
            let mapped = stmt.query_map(crate::dbapi::params_from_iter(params.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
            mapped.collect()
        })
        .unwrap_or_default();
    rows.into_iter()
        .map(|(link_id, domain, key, title, value)| {
            let pct = if total > 0 {
                ((value as f64 / total as f64) * 1000.0).round() / 10.0
            } else {
                0.0
            };
            json!({
                "key": link_id,
                "label": format!("{domain}/{key}"),
                "sublabel": title,
                "value": value,
                "pct": pct,
                "code": null,
                "icon": "link",
                "href": format!("/{ws_slug}/links/{domain}/{key}"),
            })
        })
        .collect()
}

/// Build the analytics context consumed by `analytics/_content.html`.
pub fn compute_analytics(state: &SharedState, ws: &crate::models::Workspace, f: &AnalyticsFilter) -> Value {
    let range = resolve_range(state, &ws.id, f);
    let (series_raw, points) = timeseries(state, &ws.id, f, &range);
    let total: i64 = series_raw.iter().map(|(_, v)| v).sum();

    // Previous period for delta.
    let span = range.end - range.start;
    let prev_total = count_clicks(state, &ws.id, f, range.start - span, range.start);
    let delta = if prev_total > 0 {
        Some((((total - prev_total) as f64 / prev_total as f64) * 1000.0).round() / 10.0)
    } else {
        None
    };
    let delta_dir = match delta {
        Some(d) if d > 0.0 => "up",
        Some(d) if d < 0.0 => "down",
        _ => "flat",
    };

    let (where_sql, params) = click_where(f, &ws.id, range.start, range.end);
    let (unique, qr): (i64, i64) = state
        .db
        .with(|c| {
            c.query_row(
                &format!(
                    "SELECT COUNT(DISTINCT CASE WHEN c.identity_hash != '' THEN c.identity_hash END),
                            COALESCE(SUM(CASE WHEN c.qr = 1 THEN 1 ELSE 0 END), 0)
                     FROM clicks c WHERE {where_sql}"
                ),
                crate::dbapi::params_from_iter(params.iter()),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .unwrap_or((0, 0));

    // Leads & sales in range.
    let mut conv_sql = String::from("workspace_id = ? AND created_at >= ? AND created_at < ?");
    let mut conv_params: Vec<crate::dbapi::types::Value> = vec![ws.id.clone().into(), range.start.into(), range.end.into()];
    if !f.link_id.is_empty() {
        conv_sql.push_str(" AND link_id = ?");
        conv_params.push(f.link_id.clone().into());
    }
    if !f.tag.is_empty() {
        conv_sql.push_str(" AND link_id IN (SELECT lt.link_id FROM link_tags lt WHERE lt.tag_id = ?)");
        conv_params.push(f.tag.clone().into());
    }
    if !f.folder.is_empty() {
        conv_sql.push_str(" AND link_id IN (SELECT l.id FROM links l WHERE l.folder_id = ? AND l.workspace_id = ?)");
        conv_params.push(f.folder.clone().into());
        conv_params.push(ws.id.clone().into());
    }
    let (leads, sales, revenue): (i64, i64, i64) = state
        .db
        .with(|c| {
            c.query_row(
                &format!(
                    "SELECT COALESCE(SUM(CASE WHEN event = 'lead' THEN 1 ELSE 0 END), 0),
                            COALESCE(SUM(CASE WHEN event = 'sale' THEN 1 ELSE 0 END), 0),
                            COALESCE(SUM(CASE WHEN event = 'sale' THEN amount ELSE 0 END), 0)
                     FROM conversions WHERE {conv_sql}"
                ),
                crate::dbapi::params_from_iter(conv_params.iter()),
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })
        .unwrap_or((0, 0, 0));

    let make_card = |title: &str, icon: &str, color: &str, rows: Vec<Value>| -> Value {
        json!({ "title": title, "icon": icon, "color": color, "rows": rows })
    };

    let top_links = top_links_breakdown(state, &ws.id, &ws.slug, f, range.start, range.end, total);
    let destinations = breakdown(state, &ws.id, f, range.start, range.end, "c.url", total, |k| {
        (pretty_url_for(k), None, Some("cursor".into()), None)
    });
    let referrers = breakdown(state, &ws.id, f, range.start, range.end, "c.referer", total, |k| {
        let label = if k == "(direct)" { "(direct)".to_string() } else { pretty_url_for(k) };
        let url = if k == "(direct)" { None } else { Some(format!("https://{k}")) };
        (label, None, Some("globe".into()), url)
    });
    let countries = breakdown(state, &ws.id, f, range.start, range.end, "c.country", total, |k| {
        let code = k.to_ascii_uppercase();
        let label = if k.eq_ignore_ascii_case("unknown") {
            "Unknown".to_string()
        } else {
            country_name(&code).to_string()
        };
        let badge = if code.len() == 2 { Some(code) } else { None };
        (label, badge, Some("flag".into()), None)
    });
    let regions = breakdown(state, &ws.id, f, range.start, range.end, "c.region", total, |k| {
        (k.to_string(), None, Some("pin".into()), None)
    });
    let cities = breakdown(state, &ws.id, f, range.start, range.end, "c.city", total, |k| {
        (k.to_string(), None, Some("pin".into()), None)
    });
    let devices = breakdown(state, &ws.id, f, range.start, range.end, "c.device", total, |k| {
        let icon = match k {
            "Mobile" => "smartphone",
            "Tablet" => "tablet",
            "Desktop" => "laptop",
            _ => "monitor",
        };
        (k.to_string(), None, Some(icon.into()), None)
    });
    let browsers = breakdown(state, &ws.id, f, range.start, range.end, "c.browser", total, |k| {
        (k.to_string(), None, Some("compass".into()), None)
    });
    let os_list = breakdown(state, &ws.id, f, range.start, range.end, "c.os", total, |k| {
        (k.to_string(), None, Some("monitor".into()), None)
    });
    let triggers = breakdown(state, &ws.id, f, range.start, range.end, "c.trigger", total, |k| {
        let (label, icon) = match k {
            "qr" => ("QR scan", "qr"),
            "link" => ("Link click", "cursor"),
            other => (other, "cursor"),
        };
        (label.to_string(), None, Some(icon.into()), None)
    });

    let cards = vec![
        make_card("Top Links", "link", "orange", top_links),
        make_card("Destinations", "cursor", "amber", destinations),
        make_card("Referrers", "globe", "red", referrers),
        make_card("Countries", "flag", "blue", countries),
        make_card("Regions", "pin", "teal", regions),
        make_card("Cities", "pin", "cyan", cities),
        make_card("Devices", "laptop", "green", devices),
        make_card("Browsers", "compass", "violet", browsers),
        make_card("OS", "monitor", "pink", os_list),
        make_card("Trigger", "qr", "slate", triggers),
    ];

    let chart_json = serde_json::to_string(&points).unwrap_or_else(|_| "[]".into());
    let range_label = match range.interval.as_str() {
        "24h" => "Last 24 hours".to_string(),
        "7d" => "Last 7 days".to_string(),
        "30d" => "Last 30 days".to_string(),
        "90d" => "Last 90 days".to_string(),
        "1y" => "Last 12 months".to_string(),
        "all" => "All time".to_string(),
        _ => format!("{} → {}", f.from, f.to),
    };

    json!({
        "interval": range.interval,
        "interval_label": range_label,
        "from_input": f.from,
        "to_input": f.to,
        "total": total,
        "unique": unique,
        "qr": qr,
        "leads": leads,
        "sales": sales,
        "revenue": revenue,
        "revenue_display": format!("${:.2}", revenue as f64 / 100.0),
        "prev_total": prev_total,
        "delta": delta,
        "delta_dir": delta_dir,
        "chart_json": chart_json,
        "cards": cards,
        "total_events": total,
    })
}

pub fn pretty_url_for(url: &str) -> String {
    let s = url.trim();
    if s == "(direct)" {
        return s.to_string();
    }
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let s = s.strip_prefix("www.").unwrap_or(s);
    let s = s.trim_end_matches('/');
    crate::templates::truncate_mid(s, 64)
}

fn filter_options(state: &SharedState, ws_id: &str, default_domain: &str) -> Value {
    let links: Vec<Value> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT id, domain, key, title FROM links WHERE workspace_id = ?1 AND archived = 0 ORDER BY created_at DESC LIMIT 500",
            )?;
            let rows = stmt.query_map([ws_id], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "label": format!("{}/{}", r.get::<_, String>(1)?, r.get::<_, String>(2)?),
                    "title": r.get::<_, Option<String>>(3)?,
                }))
            })?;
            rows.collect()
        })
        .unwrap_or_default();
    let distinct = |col: &str| -> Vec<String> {
        state
            .db
            .with(|c| {
                let mut stmt = c.prepare(&format!(
                    "SELECT DISTINCT {col} FROM clicks WHERE workspace_id = ?1 AND {col} IS NOT NULL AND {col} != '' AND {col} != 'Unknown' ORDER BY {col} LIMIT 200"
                ))?;
                let rows = stmt.query_map([ws_id], |r| r.get::<_, String>(0))?;
                rows.collect()
            })
            .unwrap_or_default()
    };
    json!({
        "links": links,
        "domains": workspace_domains(&state.db, ws_id, default_domain),
        "tags": workspace_tags(&state.db, ws_id),
        "folders": workspace_folders(&state.db, ws_id),
        "countries": distinct("country"),
        "devices": distinct("device"),
        "browsers": distinct("browser"),
        "oses": distinct("os"),
        "triggers": vec!["link", "qr"],
    })
}

// ───────────────────────────── analytics page ─────────────────────────────

pub async fn analytics_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/analytics"))?;
    let filter = AnalyticsFilter::from_query(&q, "30d");
    let analytics = compute_analytics(&state, &cx.ws, &filter);
    let options = filter_options(&state, &cx.ws.id, &state.config.default_domain);
    let extra = json!({
        "analytics": analytics,
        "f": filter,
        "options": options,
        "active_nav": "analytics",
        "export_query": filter.query_string(true),
        "detail_mode": false,
        "detail_url": format!("/{slug}/analytics"),
    });
    render_app(&state, &headers, &cx, "links", "Analytics", "analytics/index.html", extra)
}

// ───────────────────────────── events page ─────────────────────────────

pub const EVENTS_PER_PAGE: i64 = 50;

pub fn query_events(
    state: &SharedState,
    ws_id: &str,
    f: &AnalyticsFilter,
    range_start: i64,
    range_end: i64,
    page: i64,
) -> (Vec<ClickRow>, i64) {
    let (where_sql, params) = click_where(f, ws_id, range_start, range_end);
    let total: i64 = state
        .db
        .with(|c| {
            c.query_row(
                &format!("SELECT COUNT(*) FROM clicks c WHERE {where_sql}"),
                crate::dbapi::params_from_iter(params.iter()),
                |r| r.get(0),
            )
        })
        .unwrap_or(0);
    let max_page = ((total + EVENTS_PER_PAGE - 1) / EVENTS_PER_PAGE).max(1);
    let page = page.clamp(1, max_page);
    let offset = (page - 1) * EVENTS_PER_PAGE;
    let rows: Vec<ClickRow> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT c.id, c.click_id, c.link_id, c.domain, c.key, l.title AS link_title, COALESCE(c.url, '') AS url,
                        c.timestamp, COALESCE(c.country, 'Unknown') AS country, COALESCE(c.city, 'Unknown') AS city,
                        COALESCE(c.region, 'Unknown') AS region, COALESCE(c.device, 'Unknown') AS device,
                        COALESCE(c.browser, 'Unknown') AS browser, COALESCE(c.os, 'Unknown') AS os,
                        COALESCE(c.referer, '(direct)') AS referer, COALESCE(c.referer_url, '(direct)') AS referer_url,
                        COALESCE(c.trigger, 'link') AS trigger, c.qr, COALESCE(c.identity_hash, '') AS identity_hash
                 FROM clicks c LEFT JOIN links l ON l.id = c.link_id
                 WHERE {where_sql} ORDER BY c.timestamp DESC LIMIT ? OFFSET ?"
            ))?;
            let mut all = params.clone();
            all.push(EVENTS_PER_PAGE.into());
            all.push(offset.into());
            let mapped = stmt.query_map(crate::dbapi::params_from_iter(all.iter()), |r| {
                Ok(ClickRow {
                    id: r.get(0)?,
                    click_id: r.get(1)?,
                    link_id: r.get(2)?,
                    domain: r.get(3)?,
                    key: r.get(4)?,
                    link_title: r.get(5)?,
                    url: r.get(6)?,
                    timestamp: r.get(7)?,
                    country: r.get(8)?,
                    city: r.get(9)?,
                    region: r.get(10)?,
                    device: r.get(11)?,
                    browser: r.get(12)?,
                    os: r.get(13)?,
                    referer: r.get(14)?,
                    referer_url: r.get(15)?,
                    trigger: r.get(16)?,
                    qr: r.get::<_, i64>(17)? != 0,
                    identity_hash: r.get(18)?,
                })
            })?;
            mapped.collect()
        })
        .unwrap_or_default();
    (rows, total)
}

pub async fn events_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/events"))?;
    let filter = AnalyticsFilter::from_query(&q, "30d");
    let page = q_get(&q, "page").and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).max(1);
    let range = resolve_range(&state, &cx.ws.id, &filter);
    let (rows, total) = query_events(&state, &cx.ws.id, &filter, range.start, range.end, page);
    let total_pages = ((total + EVENTS_PER_PAGE - 1) / EVENTS_PER_PAGE).max(1);
    let page = page.min(total_pages);
    let options = filter_options(&state, &cx.ws.id, &state.config.default_domain);
    let filter_query = filter.query_string(true);
    let base_qs: String = q
        .iter()
        .filter(|(k, v)| k.as_str() != "page" && !v.is_empty())
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let extra = json!({
        "events": rows,
        "events_total": total,
        "events_page": page,
        "events_total_pages": total_pages,
        "events_has_prev": page > 1,
        "events_has_next": page < total_pages,
        "events_prev": page - 1,
        "events_next": page + 1,
        "events_qs": base_qs,
        "f": filter,
        "options": options,
        "active_nav": "events",
        "export_query": filter_query,
        "interval": range.interval,
    });
    render_app(&state, &headers, &cx, "links", "Events", "events/index.html", extra)
}

pub async fn events_export(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/events"))?;
    let filter = AnalyticsFilter::from_query(&q, "30d");
    let range = resolve_range(&state, &cx.ws.id, &filter);
    let (where_sql, params) = click_where(&filter, &cx.ws.id, range.start, range.end);
    let rows: Vec<Vec<String>> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT c.timestamp, COALESCE(c.trigger, 'link'), c.click_id, c.link_id, c.domain, c.key,
                        COALESCE(c.url, ''), COALESCE(c.country, ''), COALESCE(c.region, ''), COALESCE(c.city, ''),
                        COALESCE(c.device, ''), COALESCE(c.browser, ''), COALESCE(c.os, ''),
                        COALESCE(c.referer, ''), COALESCE(c.referer_url, ''), COALESCE(c.ua, '')
                 FROM clicks c WHERE {where_sql} ORDER BY c.timestamp DESC LIMIT 100000"
            ))?;
            let mapped = stmt.query_map(crate::dbapi::params_from_iter(params.iter()), |r| {
                let ts: i64 = r.get(0)?;
                Ok(vec![
                    dt_utc(ts).to_rfc3339(),
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                    r.get(13)?,
                    r.get(14)?,
                    r.get(15)?,
                ])
            })?;
            mapped.collect()
        })
        .unwrap_or_default();
    let mut wtr = csv::Writer::from_writer(vec![]);
    let _ = wtr.write_record([
        "timestamp", "trigger", "click_id", "link_id", "domain", "key", "destination", "country",
        "region", "city", "device", "browser", "os", "referrer", "referrer_url", "user_agent",
    ]);
    for row in rows {
        let _ = wtr.write_record(&row);
    }
    let data = wtr.into_inner().unwrap_or_default();
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/csv; charset=utf-8")),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!(
                    "attachment; filename=\"unigo-{}-events.csv\"",
                    cx.ws.slug
                ))
                .unwrap_or(HeaderValue::from_static("attachment")),
            ),
        ],
        data,
    )
        .into_response())
}

// ───────────────────────────── analytics CSV export ─────────────────────────────

pub async fn analytics_export(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/analytics"))?;
    let filter = AnalyticsFilter::from_query(&q, "30d");
    let range = resolve_range(&state, &cx.ws.id, &filter);
    let (series_raw, _) = timeseries(&state, &cx.ws.id, &filter, &range);
    let mut wtr = csv::Writer::from_writer(vec![]);
    let _ = wtr.write_record(["bucket_start_utc", "clicks"]);
    for (ms, v) in series_raw {
        let _ = wtr.write_record([dt_utc(ms).to_rfc3339(), v.to_string()]);
    }
    let data = wtr.into_inner().unwrap_or_default();
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/csv; charset=utf-8")),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!(
                    "attachment; filename=\"unigo-{}-analytics.csv\"",
                    cx.ws.slug
                ))
                .unwrap_or(HeaderValue::from_static("attachment")),
            ),
        ],
        data,
    )
        .into_response())
}

// ───────────────────────────── link detail page ─────────────────────────────

/// GET /{ws}/links/{domain}/{*key} — link overview + per-link analytics.
pub async fn link_detail_route(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, domain, key)): Path<(String, String, String)>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let next = format!("/{slug}/links/{domain}/{key}");
    let cx = require_ws(&state, &headers, &slug, &next)?;
    let key = key.trim_matches('/').to_ascii_lowercase();
    let Some(link) = get_link_by_domain_key(&state.db, &domain, &key) else {
        return Err(AppError::not_found("That link doesn't exist."));
    };
    if link.workspace_id != cx.ws.id {
        return Err(AppError::not_found("That link doesn't exist."));
    }
    let tags = load_tags_for_link(&state.db, &link.id);
    let folder_name = link.folder_id.as_ref().and_then(|fid| {
        workspace_folders(&state.db, &cx.ws.id)
            .into_iter()
            .find(|f| &f.id == fid)
            .map(|f| f.name)
    });
    let mut interval = q_get(&q, "interval").unwrap_or_else(|| "30d".into());
    if interval == "custom" {
        interval = "30d".into();
    }
    let filter = AnalyticsFilter {
        interval,
        link_id: link.id.clone(),
        domain: link.domain.clone(),
        ..Default::default()
    };
    let analytics = compute_analytics(&state, &cx.ws, &filter);
    let detail_url = format!("/{slug}/links/{}/{}", link.domain, link.key);
    let extra = json!({
        "link": link,
        "tags": tags,
        "folder_name": folder_name,
        "analytics": analytics,
        "f": filter,
        "detail_mode": true,
        "detail_url": detail_url,
        "active_nav": "links",
        "short_url": format!("{}://{}/{}", scheme(&headers), link.domain, link.key),
    });
    render_app(
        &state,
        &headers,
        &cx,
        "links",
        &format!("/{}", link.key),
        "links/detail.html",
        extra,
    )
}

// ───────────────────────────── customers page ─────────────────────────────

pub async fn customers_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/customers"))?;
    let conversions: Vec<Conversion> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT cv.*, l.domain AS link_domain, l.key AS link_key
                 FROM conversions cv LEFT JOIN links l ON l.id = cv.link_id
                 WHERE cv.workspace_id = ?1 ORDER BY cv.created_at DESC LIMIT 200",
            )?;
            let rows = stmt.query_map([&cx.ws.id], |r| {
                Ok(Conversion {
                    id: r.get("id")?,
                    workspace_id: r.get("workspace_id")?,
                    link_id: r.get("link_id")?,
                    click_id: r.get("click_id")?,
                    event: r.get("event")?,
                    customer_name: r.get("customer_name")?,
                    customer_email: r.get("customer_email")?,
                    customer_id: r.get("customer_id")?,
                    amount: r.get("amount")?,
                    currency: r.get("currency")?,
                    country: r.get("country")?,
                    created_at: r.get("created_at")?,
                    link_domain: r.get("link_domain")?,
                    link_key: r.get("link_key")?,
                })
            })?;
            rows.collect()
        })
        .unwrap_or_default();
    let revenue: i64 = conversions
        .iter()
        .filter(|c| c.event == "sale")
        .map(|c| c.amount)
        .sum();
    let extra = json!({
        "conversions": conversions,
        "active_nav": "customers",
        "app_url": app_url(&state, &headers),
        "revenue_display": format!("${:.2}", revenue as f64 / 100.0),
    });
    render_app(&state, &headers, &cx, "links", "Customers", "customers/index.html", extra)
}
