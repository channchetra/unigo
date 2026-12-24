//! Link management: list, builder modal, create/edit/delete, import/export, QR.
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use crate::dbapi::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::auth;
use crate::models::{Folder, Link, LinkWithMeta, Tag, UtmTemplate, Workspace, LINK_COLUMNS};
use crate::services::webhooks::link_payload;
use crate::util::*;

use super::common::*;
use super::SharedState;

pub const TAG_COLORS: &[&str] = &[
    "blue", "violet", "purple", "green", "emerald", "teal", "amber", "orange", "red", "pink", "gray",
];

// ───────────────────────────── cache helpers ─────────────────────────────

pub fn link_cache_key(domain: &str, key: &str) -> String {
    format!("unigo:link:{domain}:{key}")
}

pub async fn invalidate_link_cache(state: &super::AppState, domain: &str, key: &str) {
    state.kv.del(&link_cache_key(domain, key)).await;
}

/// Look up a link for redirects, using the Valkey (or in-process) cache.
pub async fn get_cached_link(state: &super::AppState, domain: &str, key: &str) -> Option<Link> {
    let cache_key = link_cache_key(domain, key);
    if let Some(raw) = state.kv.get(&cache_key).await {
        if let Ok(link) = serde_json::from_str::<Link>(&raw) {
            return Some(link);
        }
    }
    let link: Option<Link> = state
        .db
        .with(|c| {
            c.query_row(
                &format!("SELECT {LINK_COLUMNS} FROM links WHERE domain = ?1 AND key = ?2"),
                crate::dbapi::params![domain, key],
                Link::from_row,
            )
            .optional()
        })
        .ok()
        .flatten();
    if let Some(ref l) = link {
        if let Ok(json) = serde_json::to_string(l) {
            state
                .kv
                .set_ex(&cache_key, &json, state.config.link_cache_secs.max(1))
                .await;
        }
    }
    link
}

// ───────────────────────────── queries ─────────────────────────────

pub fn get_link_by_id(db: &crate::db::Db, ws_id: &str, id: &str) -> Option<Link> {
    db.with(|c| {
        c.query_row(
            &format!("SELECT {LINK_COLUMNS} FROM links WHERE workspace_id = ?1 AND id = ?2"),
            crate::dbapi::params![ws_id, id],
            Link::from_row,
        )
        .optional()
    })
    .ok()
    .flatten()
}

pub fn get_link_by_domain_key(db: &crate::db::Db, domain: &str, key: &str) -> Option<Link> {
    db.with(|c| {
        c.query_row(
            &format!("SELECT {LINK_COLUMNS} FROM links WHERE domain = ?1 AND key = ?2"),
            crate::dbapi::params![domain, key],
            Link::from_row,
        )
        .optional()
    })
    .ok()
    .flatten()
}

pub fn load_tags_for_link(db: &crate::db::Db, link_id: &str) -> Vec<Tag> {
    db.with(|c| {
        let mut stmt = c.prepare(
            "SELECT t.id, t.workspace_id, t.name, t.color, t.created_at, t.updated_at, 0 AS link_count
             FROM link_tags lt JOIN tags t ON t.id = lt.tag_id
             WHERE lt.link_id = ?1 ORDER BY t.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([link_id], Tag::from_row)?;
        rows.collect()
    })
    .unwrap_or_default()
}

pub fn workspace_tags(db: &crate::db::Db, ws_id: &str) -> Vec<Tag> {
    db.with(|c| {
        let mut stmt = c.prepare(
            "SELECT t.id, t.workspace_id, t.name, t.color, t.created_at, t.updated_at,
                    (SELECT COUNT(*) FROM link_tags lt WHERE lt.tag_id = t.id) AS link_count
             FROM tags t WHERE t.workspace_id = ?1 ORDER BY t.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([ws_id], Tag::from_row)?;
        rows.collect()
    })
    .unwrap_or_default()
}

pub fn workspace_folders(db: &crate::db::Db, ws_id: &str) -> Vec<Folder> {
    db.with(|c| {
        let mut stmt = c.prepare(
            "SELECT f.id, f.workspace_id, f.name, f.description, f.created_at, f.updated_at,
                    (SELECT COUNT(*) FROM links l WHERE l.folder_id = f.id) AS link_count
             FROM folders f WHERE f.workspace_id = ?1 ORDER BY f.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([ws_id], Folder::from_row)?;
        rows.collect()
    })
    .unwrap_or_default()
}

pub fn workspace_utm_templates(db: &crate::db::Db, ws_id: &str) -> Vec<UtmTemplate> {
    db.with(|c| {
        let mut stmt = c.prepare(
            "SELECT * FROM utm_templates WHERE workspace_id = ?1 ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([ws_id], UtmTemplate::from_row)?;
        rows.collect()
    })
    .unwrap_or_default()
}

/// Domains available to a workspace: the deployment's default domain plus any
/// custom domains added by the workspace.
pub fn workspace_domains(db: &crate::db::Db, ws_id: &str, default_domain: &str) -> Vec<String> {
    let mut out = vec![default_domain.to_string()];
    let custom: Vec<String> = db
        .with(|c| {
            let mut stmt =
                c.prepare("SELECT slug FROM domains WHERE workspace_id = ?1 ORDER BY created_at")?;
            let rows = stmt.query_map([ws_id], |r| r.get::<_, String>(0))?;
            rows.collect()
        })
        .unwrap_or_default();
    for d in custom {
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LinkFilters {
    pub search: String,
    pub domain: String,
    pub tag: String,
    pub folder: String,
    pub archived: bool,
    pub sort: String,
    pub page: i64,
}

impl LinkFilters {
    pub fn from_query(q: &QueryMap) -> Self {
        LinkFilters {
            search: q_get(q, "search").unwrap_or_default(),
            domain: q_get(q, "domain").unwrap_or_default(),
            tag: q_get(q, "tag").unwrap_or_default(),
            folder: q_get(q, "folder").unwrap_or_default(),
            archived: q_get(q, "archived").map(|v| v == "1" || v == "true").unwrap_or(false),
            sort: q_get(q, "sort").unwrap_or_else(|| "newest".into()),
            page: q_get(q, "page").and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).max(1),
        }
    }
}

pub const PER_PAGE: i64 = 10;

pub fn query_links(
    db: &crate::db::Db,
    ws_id: &str,
    f: &LinkFilters,
) -> (Vec<LinkWithMeta>, i64) {
    let mut where_sql = String::from("l.workspace_id = ? AND l.archived = ?");
    let mut params_vec: Vec<crate::dbapi::types::Value> = vec![ws_id.to_string().into(), (f.archived as i64).into()];
    if !f.domain.is_empty() {
        where_sql.push_str(" AND l.domain = ?");
        params_vec.push(f.domain.clone().into());
    }
    if !f.folder.is_empty() {
        where_sql.push_str(" AND l.folder_id = ?");
        params_vec.push(f.folder.clone().into());
    }
    if !f.tag.is_empty() {
        where_sql.push_str(" AND EXISTS (SELECT 1 FROM link_tags lt WHERE lt.link_id = l.id AND lt.tag_id = ?)");
        params_vec.push(f.tag.clone().into());
    }
    if !f.search.is_empty() {
        where_sql.push_str(" AND (l.key LIKE ? OR l.url LIKE ? OR COALESCE(l.title, '') LIKE ? OR COALESCE(l.description, '') LIKE ?)");
        let like = format!("%{}%", f.search.replace('%', "\\%").replace('_', "\\_"));
        for _ in 0..4 {
            params_vec.push(like.clone().into());
        }
    }
    let order = match f.sort.as_str() {
        "oldest" => "l.created_at ASC",
        "clicks" => "l.clicks DESC, l.created_at DESC",
        "leads" => "l.leads DESC, l.clicks DESC",
        "updated" => "l.updated_at DESC",
        _ => "l.created_at DESC",
    };

    let total: i64 = db
        .with(|c| {
            c.query_row(
                &format!("SELECT COUNT(*) FROM links l WHERE {where_sql}"),
                crate::dbapi::params_from_iter(params_vec.iter()),
                |r| r.get(0),
            )
        })
        .unwrap_or(0);

    let max_page = ((total + PER_PAGE - 1) / PER_PAGE).max(1);
    let page = f.page.min(max_page);
    let offset = (page - 1) * PER_PAGE;

    let mut rows: Vec<(Link, Option<String>)> = db
        .with(|c| {
            let sql = format!(
                "SELECT l.*, f.name AS folder_name_extra FROM links l LEFT JOIN folders f ON f.id = l.folder_id WHERE {where_sql} ORDER BY {order} LIMIT ? OFFSET ?"
            );
            // Note: folder_name is also a selected column in `l.*`? No: `l.*` has no folder_name column.
            let mut stmt = c.prepare(&sql)?;
            let mut all: Vec<crate::dbapi::types::Value> = params_vec.clone();
            all.push(PER_PAGE.into());
            all.push(offset.into());
            let mapped = stmt.query_map(crate::dbapi::params_from_iter(all.iter()), |row| {
                let link = Link::from_row(row)?;
                let folder_name: Option<String> = row.get("folder_name_extra").ok().flatten();
                Ok((link, folder_name))
            })?;
            mapped.collect()
        })
        .unwrap_or_default();

    // Tags for this workspace, and per-link membership for the current page.
    let all_tags = workspace_tags(db, ws_id);
    let mut tag_map: HashMap<String, Vec<String>> = HashMap::new();
    let _ = db.with(|c| {
        let mut stmt = c.prepare(
            "SELECT lt.link_id, lt.tag_id FROM link_tags lt JOIN links l ON l.id = lt.link_id WHERE l.workspace_id = ?1",
        )?;
        let iter = stmt.query_map([ws_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for item in iter.flatten() {
            tag_map.entry(item.0).or_default().push(item.1);
        }
        Ok(())
    });
    let tag_lookup: HashMap<&str, &Tag> = all_tags.iter().map(|t| (t.id.as_str(), t)).collect();

    // 14-day click sparkline for this page of links.
    let today = start_of_utc_day(now_ms());
    let day_ms = 86_400_000i64;
    let spark_from = today - 13 * day_ms;
    let mut sparks: HashMap<String, Vec<i64>> = HashMap::new();
    let _ = db.with(|c| {
        let mut stmt = c.prepare(
            "SELECT link_id, timestamp / 86400000 AS day, COUNT(*) FROM clicks
             WHERE workspace_id = ?1 AND timestamp >= ?2 GROUP BY link_id, day",
        )?;
        let from_day = spark_from / day_ms;
        let iter = stmt.query_map(crate::dbapi::params![ws_id, spark_from], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        })?;
        for (link_id, day, count) in iter.flatten() {
            let idx = day - from_day;
            if (0..14).contains(&idx) {
                let arr = sparks.entry(link_id).or_insert_with(|| vec![0; 14]);
                arr[idx as usize] = count;
            }
        }
        Ok(())
    });

    let mut out: Vec<LinkWithMeta> = Vec::new();
    for (link, folder_name) in rows.drain(..) {
        let tags: Vec<Tag> = tag_map
            .get(&link.id)
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| tag_lookup.get(id.as_str()).map(|t| (*t).clone()))
                    .collect()
            })
            .unwrap_or_default();
        let raw_spark = sparks.remove(&link.id).unwrap_or_else(|| vec![0; 14]);
        let max_spark = raw_spark.iter().copied().max().unwrap_or(0);
        let spark: Vec<i64> = if max_spark > 0 {
            raw_spark
                .iter()
                .map(|v| ((*v * 100 + max_spark - 1) / max_spark).clamp(0, 100))
                .collect()
        } else {
            vec![0; 14]
        };
        out.push(LinkWithMeta {
            link,
            tags,
            folder_name,
            spark,
        });
    }
    (out, total)
}

// ───────────────────────────── builder values & drafts ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GeoRow {
    pub country: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BuilderValues {
    pub id: Option<String>,
    pub mode: String, // create | edit
    pub url: String,
    pub domain: String,
    pub key: String,
    pub title: String,
    pub description: String,
    pub image: String,
    pub video: String,
    pub selected_tag_ids: Vec<String>,
    pub new_tags: String,
    pub folder_id: String,
    pub comments: String,
    pub track_conversion: bool,
    pub proxy: bool,
    pub rewrite: bool,
    pub do_index: bool,
    pub expires_at_input: String,
    pub expired_url: String,
    pub password: String,
    pub has_password: bool,
    pub remove_password: bool,
    pub max_clicks: String,
    pub ios: String,
    pub android: String,
    pub geo: Vec<GeoRow>,
    pub utm_source: String,
    pub utm_medium: String,
    pub utm_campaign: String,
    pub utm_term: String,
    pub utm_content: String,
    pub ref_param: String,
    pub splash_mode: String,
    pub active_panel: String,
}

#[derive(Debug, Clone, Default)]
pub enum PasswordChange {
    #[default]
    Keep,
    Clear,
    Set(String),
}

#[derive(Debug, Clone, Default)]
pub struct LinkDraft {
    pub domain: Option<String>,
    pub key: Option<String>,
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    pub video: Option<String>,
    pub proxy: bool,
    pub rewrite: bool,
    pub expires_at: Option<i64>,
    pub expired_url: Option<String>,
    pub password: PasswordChange,
    pub max_clicks: Option<i64>,
    pub track_conversion: bool,
    pub do_index: bool,
    pub ios: Option<String>,
    pub android: Option<String>,
    pub geo: Vec<GeoRow>,
    pub utm_source: Option<String>,
    pub utm_medium: Option<String>,
    pub utm_campaign: Option<String>,
    pub utm_term: Option<String>,
    pub utm_content: Option<String>,
    pub ref_param: Option<String>,
    pub comments: Option<String>,
    pub folder_id: Option<String>,
    /// Per-link splash screen override (`None` inherits workspace default).
    pub splash_override: Option<bool>,
    pub tag_ids: Vec<String>,
    pub new_tags: Vec<String>,
    /// Optional API-only key rule override used when `key` is omitted on create.
    pub key_rule: Option<String>,
}

fn clean(v: &str) -> Option<String> {
    let t = v.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn parse_dt_local_utc(raw: &str) -> Result<Option<i64>, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let naive = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        .map_err(|_| "Invalid expiration date.".to_string())?;
    Ok(Some(naive.and_utc().timestamp_millis()))
}

pub fn values_from_link(link: &Link, tag_ids: Vec<String>, mode: &str) -> BuilderValues {
    let geo: Vec<GeoRow> = link
        .geo
        .as_deref()
        .and_then(|g| serde_json::from_str::<HashMap<String, String>>(g).ok())
        .map(|m| {
            let mut rows: Vec<GeoRow> = m
                .into_iter()
                .map(|(country, url)| GeoRow { country, url })
                .collect();
            rows.sort_by(|a, b| a.country.cmp(&b.country));
            rows
        })
        .unwrap_or_default();
    BuilderValues {
        id: Some(link.id.clone()),
        mode: mode.to_string(),
        url: link.url.clone(),
        domain: link.domain.clone(),
        key: link.key.clone(),
        title: link.title.clone().unwrap_or_default(),
        description: link.description.clone().unwrap_or_default(),
        image: link.image.clone().unwrap_or_default(),
        video: link.video.clone().unwrap_or_default(),
        selected_tag_ids: tag_ids,
        new_tags: String::new(),
        folder_id: link.folder_id.clone().unwrap_or_default(),
        comments: link.comments.clone().unwrap_or_default(),
        track_conversion: link.track_conversion,
        proxy: link.proxy,
        rewrite: link.rewrite,
        do_index: link.do_index,
        expires_at_input: link.expires_at.map(datetime_local_input).unwrap_or_default(),
        expired_url: link.expired_url.clone().unwrap_or_default(),
        password: String::new(),
        has_password: link.password_hash.is_some(),
        remove_password: false,
        max_clicks: link.max_clicks.map(|n| n.to_string()).unwrap_or_default(),
        ios: link.ios.clone().unwrap_or_default(),
        android: link.android.clone().unwrap_or_default(),
        geo,
        utm_source: link.utm_source.clone().unwrap_or_default(),
        utm_medium: link.utm_medium.clone().unwrap_or_default(),
        utm_campaign: link.utm_campaign.clone().unwrap_or_default(),
        utm_term: link.utm_term.clone().unwrap_or_default(),
        utm_content: link.utm_content.clone().unwrap_or_default(),
        ref_param: link.ref_param.clone().unwrap_or_default(),
        splash_mode: match link.splash_override {
            Some(true) => "on".into(),
            Some(false) => "off".into(),
            None => "inherit".into(),
        },
        active_panel: String::new(),
    }
}

fn parse_builder_form(form: &FormData, mode: &str, existing: Option<&Link>) -> (LinkDraft, BuilderValues) {
    let tag_ids: Vec<String> = form.all("tag_id");
    let new_tags_raw = form.str("new_tags");
    let new_tags: Vec<String> = new_tags_raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let geo_countries = form.all("geo_country");
    let geo_urls = form.all("geo_url");
    let geo: Vec<GeoRow> = geo_countries
        .iter()
        .zip(geo_urls.iter())
        .map(|(c, u)| GeoRow {
            country: c.trim().to_ascii_uppercase(),
            url: u.trim().to_string(),
        })
        .filter(|r| !r.country.is_empty() || !r.url.is_empty())
        .collect();

    let password = form.str("password");
    let remove_password = form.bool("remove_password");
    let password_change = if remove_password {
        PasswordChange::Clear
    } else if !password.is_empty() {
        PasswordChange::Set(password.clone())
    } else {
        PasswordChange::Keep
    };

    let max_clicks = form.trimmed("max_clicks");
    let expires_raw = form.str("expires_at");
    let splash_mode_raw = form.str("splash_mode");
    let splash_override = match splash_mode_raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "enable" | "enabled" => Some(true),
        "off" | "false" | "0" | "disable" | "disabled" => Some(false),
        _ => None,
    };
    let draft = LinkDraft {
        domain: clean(&form.str("domain")),
        key: clean(&form.str("key")),
        url: form.str("url"),
        title: clean(&form.str("title")),
        description: clean(&form.str("description")),
        image: clean(&form.str("image")),
        video: clean(&form.str("video")),
        proxy: form.bool("proxy"),
        rewrite: form.bool("rewrite"),
        expires_at: parse_dt_local_utc(&expires_raw).unwrap_or(None),
        expired_url: clean(&form.str("expired_url")),
        password: password_change,
        max_clicks: max_clicks.as_deref().and_then(|v| v.parse::<i64>().ok()),
        track_conversion: form.bool("track_conversion"),
        do_index: form.bool("do_index"),
        ios: clean(&form.str("ios")),
        android: clean(&form.str("android")),
        geo: geo.clone(),
        utm_source: clean(&form.str("utm_source")),
        utm_medium: clean(&form.str("utm_medium")),
        utm_campaign: clean(&form.str("utm_campaign")),
        utm_term: clean(&form.str("utm_term")),
        utm_content: clean(&form.str("utm_content")),
        ref_param: clean(&form.str("ref")),
        comments: clean(&form.str("comments")),
        folder_id: clean(&form.str("folder_id")),
        splash_override,
        tag_ids: tag_ids.clone(),
        new_tags: new_tags.clone(),
        key_rule: None,
    };
    let values = BuilderValues {
        id: existing.map(|l| l.id.clone()),
        mode: mode.to_string(),
        url: form.str("url"),
        domain: form.str("domain"),
        key: form.str("key"),
        title: form.str("title"),
        description: form.str("description"),
        image: form.str("image"),
        video: form.str("video"),
        selected_tag_ids: tag_ids,
        new_tags: new_tags_raw,
        folder_id: form.str("folder_id"),
        comments: form.str("comments"),
        track_conversion: draft.track_conversion,
        proxy: draft.proxy,
        rewrite: draft.rewrite,
        do_index: draft.do_index,
        expires_at_input: expires_raw,
        expired_url: form.str("expired_url"),
        password,
        has_password: existing.map(|l| l.password_hash.is_some()).unwrap_or(false),
        remove_password,
        max_clicks: max_clicks.unwrap_or_default(),
        ios: form.str("ios"),
        android: form.str("android"),
        geo,
        utm_source: form.str("utm_source"),
        utm_medium: form.str("utm_medium"),
        utm_campaign: form.str("utm_campaign"),
        utm_term: form.str("utm_term"),
        utm_content: form.str("utm_content"),
        ref_param: form.str("ref"),
        splash_mode: if splash_mode_raw.trim().is_empty() { "inherit".into() } else { splash_mode_raw },
        active_panel: form.str("active_panel"),
    };
    (draft, values)
}

// ───────────────────────────── tag resolution ─────────────────────────────

pub fn resolve_tags(
    db: &crate::db::Db,
    ws_id: &str,
    tag_ids: &[String],
    new_names: &[String],
) -> Result<Vec<String>, String> {
    let existing = workspace_tags(db, ws_id);
    let by_id: HashMap<&str, &Tag> = existing.iter().map(|t| (t.id.as_str(), t)).collect();
    let by_name: HashMap<String, &Tag> = existing
        .iter()
        .map(|t| (t.name.to_ascii_lowercase(), t))
        .collect();
    let mut out: Vec<String> = Vec::new();
    for id in tag_ids {
        if by_id.contains_key(id.as_str()) && !out.contains(id) {
            out.push(id.clone());
        }
    }
    let mut tag_count = existing.len() as i64;
    for raw in new_names {
        let name: String = raw.trim().chars().take(32).collect();
        if name.is_empty() {
            continue;
        }
        if name.contains(',') {
            return Err("Tag names can't contain commas.".into());
        }
        let lower = name.to_ascii_lowercase();
        if let Some(t) = by_name.get(&lower) {
            if !out.contains(&t.id) {
                out.push(t.id.clone());
            }
            continue;
        }
        let id = new_id("tag");
        let now = now_ms();
        let color = TAG_COLORS[(tag_count as usize) % TAG_COLORS.len()];
        db.with(|c| {
            c.execute(
                "INSERT INTO tags (id, workspace_id, name, color, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?5)",
                crate::dbapi::params![id, ws_id, name, color, now],
            )
        })
        .map_err(|e| format!("Could not create tag: {e}"))?;
        tag_count += 1;
        out.push(id);
    }
    Ok(out)
}

// ───────────────────────────── create / update ─────────────────────────────

fn validate_optional_url(label: &str, raw: &Option<String>, errors: &mut Vec<String>) -> Option<String> {
    match raw {
        None => None,
        Some(v) => match normalize_url(v) {
            Ok(u) => Some(u),
            Err(e) => {
                errors.push(format!("{label}: {e}"));
                None
            }
        },
    }
}

fn check_len(label: &str, v: &Option<String>, max: usize, errors: &mut Vec<String>) {
    if let Some(s) = v {
        if s.chars().count() > max {
            errors.push(format!("{label} must be {max} characters or fewer."));
        }
    }
}

/// Generate a key that is unique on `domain`, following a workspace key rule.
pub fn generate_unique_key(
    state: &super::AppState,
    domain: &str,
    rule: Option<&str>,
) -> String {
    for _ in 0..40 {
        let candidate = generate_key_with_rule(rule);
        if normalize_key(&candidate).is_err() {
            continue;
        }
        if get_link_by_domain_key(&state.db, domain, &candidate).is_none() {
            return candidate;
        }
    }
    // Extremely unlikely fallback: plenty of default random keys.
    for _ in 0..200 {
        let candidate = random_key();
        if get_link_by_domain_key(&state.db, domain, &candidate).is_none() {
            return candidate;
        }
    }
    random_key()
}

pub fn create_link(
    state: &super::AppState,
    ws: &Workspace,
    user_id: &str,
    draft: LinkDraft,
) -> Result<Link, Vec<String>> {
    validate_and_save(state, ws, user_id, None, draft).map(|l| l.0)
}

pub fn update_link(
    state: &super::AppState,
    ws: &Workspace,
    existing: &Link,
    draft: LinkDraft,
) -> Result<Link, Vec<String>> {
    validate_and_save(state, ws, user_id_of(existing), Some(existing), draft).map(|l| l.0)
}

fn user_id_of(link: &Link) -> &str {
    link.created_by.as_deref().unwrap_or("")
}

fn validate_and_save(
    state: &super::AppState,
    ws: &Workspace,
    user_id: &str,
    existing: Option<&Link>,
    draft: LinkDraft,
) -> Result<(Link, Vec<String>), Vec<String>> {
    let mut errors: Vec<String> = Vec::new();
    let now = now_ms();
    let is_create = existing.is_none();

    // URL
    let url = match normalize_url(&draft.url) {
        Ok(u) => u,
        Err(e) => {
            errors.push(e);
            String::new()
        }
    };

    // Domain & key
    let domain = draft
        .domain
        .as_deref()
        .unwrap_or(&ws.primary_domain)
        .trim()
        .trim_end_matches('/')
        .to_ascii_lowercase();
    let allowed_domains = workspace_domains(&state.db, &ws.id, &state.config.default_domain);
    let domain_ok = allowed_domains.iter().any(|d| d.eq_ignore_ascii_case(&domain));
    if !domain_ok {
        errors.push("Choose a valid domain for this workspace.".into());
    }
    let default_domain = state.config.default_domain.clone();
    let mut key = String::new();
    match draft.key.as_deref().and_then(clean) {
        Some(raw) => match normalize_key(&raw) {
            Ok(k) => key = k,
            Err(e) => errors.push(e),
        },
        None => {
            if is_create {
                // Generate a unique key following the request override or the workspace's random key rule.
                let workspace_rule = if draft.key_rule.is_none() {
                    crate::db::workspace_key_rule(&state.db, &ws.id)
                } else {
                    None
                };
                let rule = draft.key_rule.as_deref().or(workspace_rule.as_deref());
                key = generate_unique_key(state, &domain, rule);
            } else {
                key = existing.map(|l| l.key.clone()).unwrap_or_default();
            }
        }
    }
    if !key.is_empty() && domain_ok {
        // First path segment must not collide with application routes / workspaces.
        let first_seg = key.split('/').next().unwrap_or("");
        if RESERVED_KEYS.contains(&first_seg) || RESERVED_WORKSPACE_SLUGS.contains(&first_seg) {
            errors.push(format!(
                "\"{first_seg}\" is a reserved word. Choose a different key."
            ));
        } else if domain == default_domain && key.contains('/') {
            let ws_conflict: bool = state
                .db
                .with(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM workspaces WHERE slug = ?1 COLLATE NOCASE",
                        [first_seg],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .map(|n| n > 0)
                .unwrap_or(false);
            if ws_conflict {
                errors.push(format!(
                    "\"{first_seg}\" is a workspace on this domain. Choose a different key."
                ));
            }
        }
        if errors.is_empty() {
            let owner = state
                .db
                .with(|c| {
                    c.query_row(
                        "SELECT id FROM links WHERE domain = ?1 AND key = ?2",
                        crate::dbapi::params![domain, key],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                })
                .ok()
                .flatten();
            if let Some(owner_id) = owner {
                if existing.map(|e| e.id.as_str()) != Some(owner_id.as_str()) {
                    errors.push(format!(
                        "The short link {domain}/{key} is already taken. Try another key."
                    ));
                }
            }
        }
    }

    // Text fields
    let title = draft.title.and_then(|v| clean(&v));
    let description = draft.description.and_then(|v| clean(&v));
    let comments = draft.comments.and_then(|v| clean(&v));
    check_len("Title", &title, 200, &mut errors);
    check_len("Description", &description, 1000, &mut errors);
    check_len("Comments", &comments, 1000, &mut errors);

    // Optional URLs
    let image = validate_optional_url("Social image", &draft.image.and_then(|v| clean(&v)), &mut errors);
    let video = validate_optional_url("Social video", &draft.video.and_then(|v| clean(&v)), &mut errors);
    let expired_url = draft.expired_url.and_then(|v| clean(&v));
    let expired_url = if let Some(v) = expired_url {
        match normalize_url(&v) {
            Ok(u) => Some(u),
            Err(e) => {
                errors.push(format!("Expired redirect URL: {e}"));
                None
            }
        }
    } else {
        None
    };
    let ios = draft.ios.and_then(|v| clean(&v));
    let ios = if let Some(v) = ios {
        match normalize_url(&v) {
            Ok(u) => Some(u),
            Err(e) => {
                errors.push(format!("iOS destination: {e}"));
                None
            }
        }
    } else {
        None
    };
    let android = draft.android.and_then(|v| clean(&v));
    let android = if let Some(v) = android {
        match normalize_url(&v) {
            Ok(u) => Some(u),
            Err(e) => {
                errors.push(format!("Android destination: {e}"));
                None
            }
        }
    } else {
        None
    };

    // Geo targeting
    let mut geo_map: Map<String, Value> = Map::new();
    for row in &draft.geo {
        let country = row.country.trim().to_ascii_uppercase();
        let target = row.url.trim();
        if country.is_empty() && target.is_empty() {
            continue;
        }
        if country.len() != 2 || !country.chars().all(|c| c.is_ascii_alphabetic()) {
            errors.push(format!("\"{country}\" isn't a valid 2-letter country code."));
            continue;
        }
        match normalize_url(target) {
            Ok(u) => {
                geo_map.insert(country, Value::String(u));
            }
            Err(e) => errors.push(format!("Destination for {country}: {e}")),
        }
    }
    let geo = if geo_map.is_empty() {
        None
    } else {
        Some(Value::Object(geo_map).to_string())
    };

    // UTM fields
    let utm_source = draft.utm_source.and_then(|v| clean(&v));
    let utm_medium = draft.utm_medium.and_then(|v| clean(&v));
    let utm_campaign = draft.utm_campaign.and_then(|v| clean(&v));
    let utm_term = draft.utm_term.and_then(|v| clean(&v));
    let utm_content = draft.utm_content.and_then(|v| clean(&v));
    let ref_param = draft.ref_param.and_then(|v| clean(&v));
    for (label, field) in [
        ("UTM source", &utm_source),
        ("UTM medium", &utm_medium),
        ("UTM campaign", &utm_campaign),
        ("UTM term", &utm_term),
        ("UTM content", &utm_content),
        ("Ref parameter", &ref_param),
    ] {
        check_len(label, field, 255, &mut errors);
    }

    // Expiration
    let expires_at = draft.expires_at;
    if is_create {
        if let Some(t) = expires_at {
            if t <= now {
                errors.push("Expiration must be in the future.".into());
            }
        }
    }

    // Click limit
    if let Some(m) = draft.max_clicks {
        if m < 1 {
            errors.push("Click limit must be a positive whole number.".into());
        }
    }

    // Folder
    let folder_id = draft.folder_id.and_then(|v| clean(&v));
    if let Some(fid) = &folder_id {
        let ok: bool = state
            .db
            .with(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM folders WHERE id = ?1 AND workspace_id = ?2",
                    crate::dbapi::params![fid, ws.id],
                    |r| r.get::<_, i64>(0),
                )
            })
            .map(|n| n > 0)
            .unwrap_or(false);
        if !ok {
            errors.push("Choose a valid folder.".into());
        }
    }

    // Tags
    let tag_ids = match resolve_tags(&state.db, &ws.id, &draft.tag_ids, &draft.new_tags) {
        Ok(ids) => ids,
        Err(e) => {
            errors.push(e);
            Vec::new()
        }
    };

    if !errors.is_empty() {
        return Err(errors);
    }

    // Password handling
    let password_hash: Option<String> = match &draft.password {
        PasswordChange::Keep => existing.and_then(|l| l.password_hash.clone()),
        PasswordChange::Clear => None,
        PasswordChange::Set(pw) => {
            if pw.len() > 128 {
                return Err(vec!["Password must be 128 characters or fewer.".into()]);
            }
            match auth::hash_link_password(pw) {
                Ok(h) => Some(h),
                Err(e) => return Err(vec![format!("Could not secure password: {e}")]),
            }
        }
    };

    let link_id = existing
        .map(|l| l.id.clone())
        .unwrap_or_else(|| new_id("lnk"));
    let created_at = existing.map(|l| l.created_at).unwrap_or(now);
    let created_by = existing
        .and_then(|l| l.created_by.clone())
        .or_else(|| if user_id.is_empty() { None } else { Some(user_id.to_string()) });

    let link = Link {
        id: link_id.clone(),
        workspace_id: ws.id.clone(),
        domain: domain.clone(),
        key: key.clone(),
        url,
        title,
        description,
        image,
        video,
        proxy: draft.proxy,
        rewrite: draft.rewrite,
        archived: existing.map(|l| l.archived).unwrap_or(false),
        expires_at,
        expired_url,
        password_hash,
        max_clicks: draft.max_clicks,
        clicks: existing.map(|l| l.clicks).unwrap_or(0),
        leads: existing.map(|l| l.leads).unwrap_or(0),
        sales: existing.map(|l| l.sales).unwrap_or(0),
        sale_amount: existing.map(|l| l.sale_amount).unwrap_or(0),
        last_clicked_at: existing.and_then(|l| l.last_clicked_at),
        track_conversion: draft.track_conversion,
        do_index: draft.do_index,
        ios,
        android,
        geo,
        utm_source,
        utm_medium,
        utm_campaign,
        utm_term,
        utm_content,
        ref_param,
        comments,
        folder_id,
        splash_override: draft.splash_override,
        created_by,
        created_at,
        updated_at: now,
    };

    let save_result = state.db.tx(|tx| {
        if is_create {
            insert_link_row(tx, &link)?;
        } else {
            update_link_row(tx, &link)?;
        }
        tx.execute("DELETE FROM link_tags WHERE link_id = ?1", [&link.id])?;
        for tid in &tag_ids {
            tx.execute(
                "INSERT OR IGNORE INTO link_tags (link_id, tag_id) VALUES (?1, ?2)",
                crate::dbapi::params![link.id, tid],
            )?;
        }
        Ok(())
    });
    if let Err(e) = save_result {
        return Err(vec![format!("Could not save link: {e}")]);
    }

    // Cache invalidation and webhooks are handled by the async callers.
    Ok((link, tag_ids))
}

fn insert_link_row(tx: &crate::dbapi::Transaction, l: &Link) -> crate::dbapi::Result<()> {
    tx.execute(
        "INSERT INTO links (
            id, workspace_id, domain, key, url, title, description, image, video,
            proxy, rewrite, archived, expires_at, expired_url, password_hash, max_clicks,
            clicks, leads, sales, sale_amount, last_clicked_at, track_conversion, do_index,
            ios, android, geo, utm_source, utm_medium, utm_campaign, utm_term, utm_content,
            ref_param, comments, folder_id, created_by, created_at, updated_at, splash_override
        ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37,?38)",
        crate::dbapi::params![
            l.id, l.workspace_id, l.domain, l.key, l.url, l.title, l.description, l.image, l.video,
            l.proxy as i64, l.rewrite as i64, l.archived as i64, l.expires_at, l.expired_url, l.password_hash, l.max_clicks,
            l.clicks, l.leads, l.sales, l.sale_amount, l.last_clicked_at, l.track_conversion as i64, l.do_index as i64,
            l.ios, l.android, l.geo, l.utm_source, l.utm_medium, l.utm_campaign, l.utm_term, l.utm_content,
            l.ref_param, l.comments, l.folder_id, l.created_by, l.created_at, l.updated_at, l.splash_override
        ],
    )?;
    Ok(())
}

fn update_link_row(tx: &crate::dbapi::Transaction, l: &Link) -> crate::dbapi::Result<()> {
    tx.execute(
        "UPDATE links SET domain=?2, key=?3, url=?4, title=?5, description=?6, image=?7, video=?8,
            proxy=?9, rewrite=?10, expires_at=?11, expired_url=?12, password_hash=?13, max_clicks=?14,
            track_conversion=?15, do_index=?16, ios=?17, android=?18, geo=?19, utm_source=?20,
            utm_medium=?21, utm_campaign=?22, utm_term=?23, utm_content=?24, ref_param=?25, comments=?26,
            folder_id=?27, splash_override=?28, updated_at=?29
         WHERE id=?1 AND workspace_id=?30",
        crate::dbapi::params![
            l.id, l.domain, l.key, l.url, l.title, l.description, l.image, l.video,
            l.proxy as i64, l.rewrite as i64, l.expires_at, l.expired_url, l.password_hash, l.max_clicks,
            l.track_conversion as i64, l.do_index as i64, l.ios, l.android, l.geo, l.utm_source,
            l.utm_medium, l.utm_campaign, l.utm_term, l.utm_content, l.ref_param, l.comments,
            l.folder_id, l.splash_override, l.updated_at, l.workspace_id
        ],
    )?;
    Ok(())
}

pub fn link_event_payload(db: &crate::db::Db, link: &Link) -> Value {
    let mut payload = link_payload(link);
    let tags: Vec<Value> = load_tags_for_link(db, &link.id)
        .into_iter()
        .map(|t| json!({ "id": t.id, "name": t.name, "color": t.color }))
        .collect();
    if let Value::Object(ref mut m) = payload {
        m.insert("tags".into(), Value::Array(tags));
    }
    payload
}

// ───────────────────────────── page handlers ─────────────────────────────

pub async fn index(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let filters = LinkFilters::from_query(&q);
    let (links, total) = query_links(&state.db, &cx.ws.id, &filters);
    let tags = workspace_tags(&state.db, &cx.ws.id);
    let folders = workspace_folders(&state.db, &cx.ws.id);
    let domains = workspace_domains(&state.db, &cx.ws.id, &state.config.default_domain);
    let active_count: i64 = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM links WHERE workspace_id = ?1 AND archived = 0",
                [&cx.ws.id],
                |r| r.get(0),
            )
        })
        .unwrap_or(0);
    let archived_count: i64 = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM links WHERE workspace_id = ?1 AND archived = 1",
                [&cx.ws.id],
                |r| r.get(0),
            )
        })
        .unwrap_or(0);
    let total_pages = ((total + PER_PAGE - 1) / PER_PAGE).max(1);
    let page = filters.page.min(total_pages);
    let has_filters = !filters.search.is_empty()
        || !filters.domain.is_empty()
        || !filters.tag.is_empty()
        || !filters.folder.is_empty();

    let extra = json!({
        "links": links,
        "total": total,
        "total_pages": total_pages,
        "page": page,
        "has_prev": page > 1,
        "has_next": page < total_pages,
        "prev_page": page - 1,
        "next_page": page + 1,
        "filters": filters,
        "has_filters": has_filters,
        "tags": tags,
        "folders": folders,
        "domains": domains,
        "active_count": active_count,
        "archived_count": archived_count,
        "now": now_ms(),
        "active_nav": "links",
        "query_suffix": build_query_suffix(&q, &["page"]),
    });
    render_app(&state, &headers, &cx, "links", "Links", "links/index.html", extra)
}

pub fn build_query_suffix(q: &QueryMap, omit: &[&str]) -> String {
    let mut pairs: Vec<(String, String)> = q
        .iter()
        .filter(|(k, v)| !omit.contains(&k.as_str()) && !v.is_empty())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    pairs.sort();
    if pairs.is_empty() {
        return String::new();
    }
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(&k, &v);
    }
    format!("?{}", ser.finish())
}

fn allowed_domains_for_ws(state: &super::AppState, ws_id: &str) -> Vec<String> {
    workspace_domains(&state.db, ws_id, &state.config.default_domain)
}

async fn builder_context(
    state: &super::AppState,
    cx: &WsCtx,
    headers: &HeaderMap,
    values: BuilderValues,
    errors: Vec<String>,
) -> Value {
    let scheme = super::common::scheme(headers);
    let key_rule = crate::db::workspace_key_rule(&state.db, &cx.ws.id).unwrap_or_default();
    let key_rule_pattern = crate::util::parse_key_rule(&key_rule)
        .map(|r| matches!(r, crate::util::KeyRule::Pattern(_)))
        .unwrap_or(false);
    json!({
        "values": values,
        "errors": errors,
        "domains": allowed_domains_for_ws(state, &cx.ws.id),
        "tags": workspace_tags(&state.db, &cx.ws.id),
        "folders": workspace_folders(&state.db, &cx.ws.id),
        "utm_templates": workspace_utm_templates(&state.db, &cx.ws.id),
        "ws": cx.ws,
        "scheme": scheme,
        "key_rule": key_rule,
        "key_rule_pattern": key_rule_pattern,
        "splash_default": crate::db::workspace_splash(&state.db, &cx.ws.id).enabled,
    })
}

pub async fn new_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let domains = allowed_domains_for_ws(&state, &cx.ws.id);
    let default_domain = if domains.iter().any(|d| d == &cx.ws.primary_domain) {
        cx.ws.primary_domain.clone()
    } else {
        domains.first().cloned().unwrap_or_else(|| state.config.default_domain.clone())
    };
    let key_rule = crate::db::workspace_key_rule(&state.db, &cx.ws.id);
    let initial_key = generate_unique_key(&state, &default_domain, key_rule.as_deref());
    let mut vals = BuilderValues {
        domain: default_domain,
        key: initial_key,
        mode: "create".into(),
        ..Default::default()
    };
    // Duplicate from an existing link?
    if let Some(dup_id) = q_get(&q, "duplicate") {
        if let Some(link) = get_link_by_id(&state.db, &cx.ws.id, &dup_id) {
            let tag_ids = load_tags_for_link(&state.db, &link.id).into_iter().map(|t| t.id).collect();
            let mut v = values_from_link(&link, tag_ids, "create");
            v.id = None;
            v.password = String::new();
            v.has_password = false;
            // Give the duplicate a fresh random key following the workspace rule.
            v.key = generate_unique_key(&state, &v.domain, key_rule.as_deref());
            vals = v;
        }
    } else if let Some(url) = q_get(&q, "url") {
        if normalize_url(&url).is_ok() {
            vals.url = url;
        }
    }
    let ctx = builder_context(&state, &cx, &headers, vals, vec![]).await;
    render_partial(&state, "links/builder.html", ctx)
}

/// GET /{ws}/links/random-key — generate a unique key honoring the workspace rule.
pub async fn random_key_api(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let domains = allowed_domains_for_ws(&state, &cx.ws.id);
    let domain = q_get(&q, "domain")
        .map(|d| d.trim().to_ascii_lowercase())
        .filter(|d| domains.iter().any(|x| x.eq_ignore_ascii_case(d)))
        .unwrap_or_else(|| cx.ws.primary_domain.clone());
    let rule = crate::db::workspace_key_rule(&state.db, &cx.ws.id);
    let key = generate_unique_key(&state, &domain, rule.as_deref());
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        serde_json::json!({ "key": key, "rule": rule.unwrap_or_default() }).to_string(),
    )
        .into_response())
}

pub async fn edit_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let Some(id) = q_get(&q, "id") else {
        return Err(AppError::bad_request("Missing link id."));
    };
    let Some(link) = get_link_by_id(&state.db, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That link doesn't exist."));
    };
    let tag_ids = load_tags_for_link(&state.db, &link.id).into_iter().map(|t| t.id).collect();
    let values = values_from_link(&link, tag_ids, "edit");
    let ctx = builder_context(&state, &cx, &headers, values, vec![]).await;
    render_partial(&state, "links/builder.html", ctx)
}

pub async fn create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let (draft, values) = parse_builder_form(&form, "create", None);
    match create_link(&state, &cx.ws, &cx.user.id, draft) {
        Ok(link) => {
            state.kv.del(&link_cache_key(&link.domain, &link.key)).await;
            let payload = link_event_payload(&state.db, &link);
            let state_arc = state.clone();
            let ws_id = cx.ws.id.clone();
            crate::services::webhooks::spawn_dispatch(&state_arc, &ws_id, "link.created", payload);
            if headers.contains_key("hx-request") {
                Ok(hx_refresh(&headers, "success", "Link created!"))
            } else {
                Ok(redirect_response(
                    &format!("/{slug}/links"),
                    Some(("success", "Link created!")),
                    Some(&headers),
                ))
            }
        }
        Err(errors) => {
            let ctx = builder_context(&state, &cx, &headers, values, errors).await;
            render_partial(&state, "links/builder.html", ctx)
        }
    }
}

pub async fn update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let Some(existing) = get_link_by_id(&state.db, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That link doesn't exist."));
    };
    let (draft, values) = parse_builder_form(&form, "edit", Some(&existing));
    match update_link(&state, &cx.ws, &existing, draft) {
        Ok(link) => {
            invalidate_link_cache(&state, &existing.domain, &existing.key).await;
            invalidate_link_cache(&state, &link.domain, &link.key).await;
            let payload = link_event_payload(&state.db, &link);
            crate::services::webhooks::spawn_dispatch(&state, &cx.ws.id, "link.updated", payload);
            if headers.contains_key("hx-request") {
                Ok(hx_refresh(&headers, "success", "Link updated!"))
            } else {
                Ok(redirect_response(
                    &format!("/{slug}/links"),
                    Some(("success", "Link updated!")),
                    Some(&headers),
                ))
            }
        }
        Err(errors) => {
            let ctx = builder_context(&state, &cx, &headers, values, errors).await;
            render_partial(&state, "links/builder.html", ctx)
        }
    }
}

pub async fn archive(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let Some(link) = get_link_by_id(&state.db, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That link doesn't exist."));
    };
    let now_archived = !link.archived;
    state.db.with(|c| {
        c.execute(
            "UPDATE links SET archived = ?1, updated_at = ?2 WHERE id = ?3",
            crate::dbapi::params![now_archived as i64, now_ms(), link.id],
        )
    })?;
    if let Some(mut updated) = get_link_by_id(&state.db, &cx.ws.id, &id) {
        updated.archived = now_archived;
        let payload = link_event_payload(&state.db, &updated);
        crate::services::webhooks::spawn_dispatch(&state, &cx.ws.id, "link.updated", payload);
    }
    let msg = if now_archived { "Link archived." } else { "Link restored." };
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", msg))
    } else {
        Ok(redirect_response(&format!("/{slug}/links"), Some(("success", msg)), Some(&headers)))
    }
}

pub async fn destroy(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let Some(link) = get_link_by_id(&state.db, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That link doesn't exist."));
    };
    let payload = link_event_payload(&state.db, &link);
    state
        .db
        .with(|c| c.execute("DELETE FROM links WHERE id = ?1 AND workspace_id = ?2", crate::dbapi::params![id, cx.ws.id]))?;
    invalidate_link_cache(&state, &link.domain, &link.key).await;
    crate::services::webhooks::spawn_dispatch(&state, &cx.ws.id, "link.deleted", payload);
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "Link deleted."))
    } else {
        Ok(redirect_response(&format!("/{slug}/links"), Some(("success", "Link deleted.")), Some(&headers)))
    }
}

// ───────────────────────────── CSV export / import ─────────────────────────────

pub async fn export_csv(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let all_links: Vec<Link> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                &format!("SELECT {LINK_COLUMNS} FROM links WHERE workspace_id = ?1 ORDER BY created_at DESC"),
            )?;
            let rows = stmt.query_map([&cx.ws.id], Link::from_row)?;
            rows.collect()
        })
        .unwrap_or_default();
    let folders = workspace_folders(&state.db, &cx.ws.id);
    let folder_names: HashMap<String, String> = folders
        .iter()
        .map(|f| (f.id.clone(), f.name.clone()))
        .collect();

    let mut wtr = csv::Writer::from_writer(vec![]);
    let _ = wtr.write_record([
        "id", "shortLink", "url", "domain", "key", "title", "description", "tags", "folder",
        "clicks", "leads", "sales", "archived", "createdAt", "expiresAt", "passwordProtected",
        "trackConversion", "utm_source", "utm_medium", "utm_campaign", "utm_term", "utm_content",
    ]);
    for l in &all_links {
        let link_tags: Vec<String> = load_tags_for_link(&state.db, &l.id)
            .into_iter()
            .map(|t| t.name)
            .collect();
        let folder = l
            .folder_id
            .as_ref()
            .and_then(|id| folder_names.get(id))
            .cloned()
            .unwrap_or_default();
        let row: Vec<String> = vec![
            l.id.clone(),
            format!("https://{}/{}", l.domain, l.key),
            l.url.clone(),
            l.domain.clone(),
            l.key.clone(),
            l.title.clone().unwrap_or_default(),
            l.description.clone().unwrap_or_default(),
            link_tags.join(";"),
            folder,
            l.clicks.to_string(),
            l.leads.to_string(),
            l.sales.to_string(),
            if l.archived { "true" } else { "false" }.to_string(),
            crate::util::dt_utc(l.created_at).to_rfc3339(),
            l.expires_at
                .map(|t| crate::util::dt_utc(t).to_rfc3339())
                .unwrap_or_default(),
            if l.password_hash.is_some() { "true" } else { "false" }.to_string(),
            if l.track_conversion { "true" } else { "false" }.to_string(),
            l.utm_source.clone().unwrap_or_default(),
            l.utm_medium.clone().unwrap_or_default(),
            l.utm_campaign.clone().unwrap_or_default(),
            l.utm_term.clone().unwrap_or_default(),
            l.utm_content.clone().unwrap_or_default(),
        ];
        let _ = wtr.write_record(&row);
    }
    let data = wtr.into_inner().unwrap_or_default();
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/csv; charset=utf-8")),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!("attachment; filename=\"unigo-{}-links.csv\"", cx.ws.slug)).unwrap_or(HeaderValue::from_static("attachment")),
            ),
        ],
        data,
    )
        .into_response())
}

pub async fn import_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    render_partial(
        &state,
        "links/import.html",
        json!({ "csv": "", "sheet_url": "", "tab": "csv", "errors": [], "result": null, "ws": cx.ws }),
    )
}

fn import_source_tab(source: &str) -> &'static str {
    match source {
        "file" => "file",
        "google_sheet" => "sheet",
        _ => "csv",
    }
}

pub async fn import(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    req: axum::extract::Request,
) -> AppResult<Response> {
    use axum::extract::{FromRequest, Multipart};
    use crate::services::importer::{self, MAX_IMPORT_BYTES};

    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let mut errors: Vec<String> = Vec::new();
    let mut source = String::new();
    let mut csv_text = String::new();
    let mut sheet_url = String::new();
    let mut file_name = String::new();
    let mut file_bytes: Option<Vec<u8>> = None;

    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.starts_with("multipart/form-data") {
        match Multipart::from_request(req, &state).await {
            Ok(mut multipart) => loop {
                match multipart.next_field().await {
                    Ok(Some(field)) => {
                        let name = field.name().unwrap_or("").to_string();
                        let fname = field.file_name().unwrap_or("").to_string();
                        match name.as_str() {
                            "file" => {
                                file_name = fname;
                                match field.bytes().await {
                                    Ok(data) => {
                                        if data.len() > MAX_IMPORT_BYTES {
                                            errors.push(format!(
                                                "The uploaded file is larger than {} MB.",
                                                MAX_IMPORT_BYTES / (1024 * 1024)
                                            ));
                                        } else {
                                            file_bytes = Some(data.to_vec());
                                        }
                                    }
                                    Err(_) => errors.push("Could not read the uploaded file.".into()),
                                }
                            }
                            "csv" => csv_text = field.text().await.unwrap_or_default(),
                            "sheet_url" => sheet_url = field.text().await.unwrap_or_default(),
                            "source" => source = field.text().await.unwrap_or_default(),
                            _ => {}
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        errors.push("Could not read the upload. The file may be too large (limit 12 MB).".into());
                        break;
                    }
                }
            },
            Err(_) => errors.push("Could not read the uploaded form.".into()),
        }
    } else {
        match axum::body::to_bytes(req.into_body(), 1024 * 1024 * 2).await {
            Ok(bytes) => {
                let pairs: Vec<(String, String)> = url::form_urlencoded::parse(&bytes)
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                let form = FormData::from_pairs(pairs);
                source = form.str("source");
                csv_text = form.str("csv");
                sheet_url = form.str("sheet_url");
            }
            Err(_) => errors.push("The import request was too large.".into()),
        }
    }
    source = source.trim().to_ascii_lowercase();
    if source.is_empty() {
        source = if file_bytes.is_some() || !file_name.is_empty() {
            "file".into()
        } else {
            "csv".into()
        };
    }
    let tab = import_source_tab(&source);

    let mut parsed: Vec<importer::ParsedRow> = Vec::new();
    if errors.is_empty() {
        match source.as_str() {
            "csv" => {
                if csv_text.trim().is_empty() {
                    errors.push("Paste some CSV rows first.".into());
                } else {
                    match importer::parse_csv(&csv_text) {
                        Ok(rows) => parsed = rows,
                        Err(e) => errors.push(e),
                    }
                }
            }
            "file" => match file_bytes {
                Some(bytes) if !bytes.is_empty() => {
                    let ext = file_name
                        .rsplit('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if ext == "csv" {
                        let text = String::from_utf8_lossy(&bytes).to_string();
                        match importer::parse_csv(&text) {
                            Ok(rows) => parsed = rows,
                            Err(e) => errors.push(e),
                        }
                    } else {
                        match importer::parse_excel(&bytes) {
                            Ok(rows) => parsed = rows,
                            Err(e) => errors.push(e),
                        }
                    }
                }
                _ => errors.push("Choose a CSV or Excel file (.csv, .xlsx, .xls, .xlsb, .ods) to upload.".into()),
            },
            "google_sheet" => {
                match importer::fetch_google_sheet_csv(&state.http, &state.config.google_sheets_base, &sheet_url).await {
                    Ok(text) => match importer::parse_csv(&text) {
                        Ok(rows) => parsed = rows,
                        Err(e) => errors.push(e),
                    },
                    Err(e) => errors.push(e),
                }
            }
            _ => errors.push("Unknown import source.".into()),
        }
    }

    let mut created = 0usize;
    let mut skipped = 0usize;
    if !parsed.is_empty() {
        // Resolve folder names once for the whole batch.
        let folders = workspace_folders(&state.db, &cx.ws.id);
        for pr in parsed {
            let line = pr.line;
            let row = pr.row;
            if row.url.trim().is_empty() {
                skipped += 1;
                errors.push(format!("Row {line}: missing url"));
                continue;
            }
            let folder_id = row.folder.as_deref().and_then(|name| {
                folders
                    .iter()
                    .find(|f| f.name.eq_ignore_ascii_case(name))
                    .map(|f| f.id.clone())
            });
            let draft = LinkDraft {
                domain: row.domain,
                key: row.key,
                url: row.url,
                title: row.title,
                description: row.description,
                folder_id,
                new_tags: row.tags,
                ..Default::default()
            };
            match create_link(&state, &cx.ws, &cx.user.id, draft) {
                Ok(link) => {
                    invalidate_link_cache(&state, &link.domain, &link.key).await;
                    created += 1;
                }
                Err(errs) => {
                    skipped += 1;
                    errors.push(format!("Row {line}: {}", errs.join(" ")));
                }
            }
        }
    }
    if created > 0 && headers.contains_key("hx-request") {
        let msg = format!("Imported {created} link(s){}", if skipped > 0 { format!(", skipped {skipped}") } else { String::new() });
        return Ok(hx_refresh(&headers, "success", &msg));
    }
    let ctx = json!({
        "csv": csv_text,
        "sheet_url": sheet_url,
        "tab": tab,
        "errors": errors,
        "result": { "created": created, "skipped": skipped },
        "ws": cx.ws,
    });
    render_partial(&state, "links/import.html", ctx)
}

// ───────────────────────────── QR modal ─────────────────────────────

pub async fn qr_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/links"))?;
    let Some(link) = get_link_by_id(&state.db, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That link doesn't exist."));
    };
    let short_url = format!("{}://{}/{}", scheme(&headers), link.domain, link.key);
    render_partial(
        &state,
        "links/qr.html",
        json!({ "link": link, "short_url": short_url, "ws": cx.ws }),
    )
}
