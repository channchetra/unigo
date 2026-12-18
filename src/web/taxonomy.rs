//! Library management: tags, folders and UTM templates.
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use crate::models::{Folder, Tag, UtmTemplate};
use crate::plans::plan_limits;
use crate::util::*;

use super::common::*;
use super::links::{workspace_folders, workspace_tags, workspace_utm_templates, TAG_COLORS};
use super::SharedState;

fn find_tag(state: &SharedState, ws_id: &str, id: &str) -> Option<Tag> {
    workspace_tags(&state.db, ws_id).into_iter().find(|t| t.id == id)
}

fn find_folder(state: &SharedState, ws_id: &str, id: &str) -> Option<Folder> {
    workspace_folders(&state.db, ws_id).into_iter().find(|f| f.id == id)
}

fn find_utm(state: &SharedState, ws_id: &str, id: &str) -> Option<UtmTemplate> {
    workspace_utm_templates(&state.db, ws_id).into_iter().find(|u| u.id == id)
}

fn normalize_color(raw: &str) -> String {
    if TAG_COLORS.contains(&raw) {
        raw.to_string()
    } else {
        "blue".to_string()
    }
}

// ───────────────────────────── tags ─────────────────────────────

pub async fn tags_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/tags"))?;
    let tags = workspace_tags(&state.db, &cx.ws.id);
    let extra = json!({ "tags": tags, "active_nav": "tags", "colors": TAG_COLORS });
    render_app(&state, &headers, &cx, "links", "Tags", "tags/index.html", extra)
}

pub async fn tag_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/tags"))?;
    let existing = q_get(&q, "id").and_then(|id| find_tag(&state, &cx.ws.id, &id));
    let values = json!({
        "id": existing.as_ref().map(|t| t.id.clone()),
        "name": existing.as_ref().map(|t| t.name.clone()).unwrap_or_default(),
        "color": existing.as_ref().map(|t| t.color.clone()).unwrap_or_else(|| "blue".into()),
    });
    render_partial(
        &state,
        "modals/tag.html",
        json!({ "values": values, "error": null, "colors": TAG_COLORS, "is_edit": existing.is_some(), "ws": cx.ws }),
    )
}

pub async fn tag_create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/tags"))?;
    let name = form.str("name").trim().to_string();
    let color = normalize_color(&form.str("color"));
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/tag.html",
            json!({
                "values": { "id": null, "name": name, "color": color },
                "error": msg, "colors": TAG_COLORS, "is_edit": false, "ws": cx.ws
            }),
        )
    };
    if name.is_empty() || name.chars().count() > 32 {
        return fail("Tag name must be 1-32 characters.");
    }
    if name.contains(',') {
        return fail("Tag names can't contain commas.");
    }
    let existing = workspace_tags(&state.db, &cx.ws.id);
    let limits = plan_limits(&cx.ws.plan);
    if existing.len() as i64 >= limits.tags {
        return fail(&format!("You've reached your plan's tag limit ({}).", limits.tags));
    }
    if existing.iter().any(|t| t.name.eq_ignore_ascii_case(&name)) {
        return fail("A tag with that name already exists.");
    }
    let id = new_id("tag");
    let now = now_ms();
    state.db.with(|c| {
        c.execute(
            "INSERT INTO tags (id, workspace_id, name, color, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?5)",
            rusqlite::params![id, cx.ws.id, name, color, now],
        )
    })?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "Tag created."))
    } else {
        Ok(redirect_response(&format!("/{slug}/tags"), Some(("success", "Tag created.")), Some(&headers)))
    }
}

pub async fn tag_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/tags"))?;
    let Some(existing) = find_tag(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That tag doesn't exist."));
    };
    let name = form.str("name").trim().to_string();
    let color = normalize_color(&form.str("color"));
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/tag.html",
            json!({
                "values": { "id": existing.id, "name": name, "color": color },
                "error": msg, "colors": TAG_COLORS, "is_edit": true, "ws": cx.ws
            }),
        )
    };
    if name.is_empty() || name.chars().count() > 32 {
        return fail("Tag name must be 1-32 characters.");
    }
    if name.contains(',') {
        return fail("Tag names can't contain commas.");
    }
    let tags = workspace_tags(&state.db, &cx.ws.id);
    if tags
        .iter()
        .any(|t| t.id != existing.id && t.name.eq_ignore_ascii_case(&name))
    {
        return fail("A tag with that name already exists.");
    }
    state.db.with(|c| {
        c.execute(
            "UPDATE tags SET name = ?1, color = ?2, updated_at = ?3 WHERE id = ?4 AND workspace_id = ?5",
            rusqlite::params![name, color, now_ms(), id, cx.ws.id],
        )
    })?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "Tag updated."))
    } else {
        Ok(redirect_response(&format!("/{slug}/tags"), Some(("success", "Tag updated.")), Some(&headers)))
    }
}

pub async fn tag_delete(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/tags"))?;
    state
        .db
        .with(|c| c.execute("DELETE FROM tags WHERE id = ?1 AND workspace_id = ?2", rusqlite::params![id, cx.ws.id]))?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "Tag deleted."))
    } else {
        Ok(redirect_response(&format!("/{slug}/tags"), Some(("success", "Tag deleted.")), Some(&headers)))
    }
}

// ───────────────────────────── folders ─────────────────────────────

pub async fn folders_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/folders"))?;
    let folders = workspace_folders(&state.db, &cx.ws.id);
    let extra = json!({ "folders": folders, "active_nav": "folders" });
    render_app(&state, &headers, &cx, "links", "Folders", "folders/index.html", extra)
}

pub async fn folder_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/folders"))?;
    let existing = q_get(&q, "id").and_then(|id| find_folder(&state, &cx.ws.id, &id));
    let values = json!({
        "id": existing.as_ref().map(|f| f.id.clone()),
        "name": existing.as_ref().map(|f| f.name.clone()).unwrap_or_default(),
        "description": existing.as_ref().and_then(|f| f.description.clone()).unwrap_or_default(),
    });
    render_partial(
        &state,
        "modals/folder.html",
        json!({ "values": values, "error": null, "is_edit": existing.is_some(), "ws": cx.ws }),
    )
}

pub async fn folder_create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/folders"))?;
    let name = form.str("name").trim().to_string();
    let description = form.trimmed("description");
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/folder.html",
            json!({
                "values": { "id": null, "name": name, "description": description.clone().unwrap_or_default() },
                "error": msg, "is_edit": false, "ws": cx.ws
            }),
        )
    };
    if name.is_empty() || name.chars().count() > 60 {
        return fail("Folder name must be 1-60 characters.");
    }
    if let Some(d) = &description {
        if d.chars().count() > 200 {
            return fail("Description must be 200 characters or fewer.");
        }
    }
    let folders = workspace_folders(&state.db, &cx.ws.id);
    let limits = plan_limits(&cx.ws.plan);
    if folders.len() as i64 >= limits.folders {
        return fail(&format!("You've reached your plan's folder limit ({}).", limits.folders));
    }
    if folders.iter().any(|f| f.name.eq_ignore_ascii_case(&name)) {
        return fail("A folder with that name already exists.");
    }
    let id = new_id("fld");
    let now = now_ms();
    state.db.with(|c| {
        c.execute(
            "INSERT INTO folders (id, workspace_id, name, description, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?5)",
            rusqlite::params![id, cx.ws.id, name, description, now],
        )
    })?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "Folder created."))
    } else {
        Ok(redirect_response(&format!("/{slug}/folders"), Some(("success", "Folder created.")), Some(&headers)))
    }
}

pub async fn folder_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/folders"))?;
    let Some(existing) = find_folder(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That folder doesn't exist."));
    };
    let name = form.str("name").trim().to_string();
    let description = form.trimmed("description");
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/folder.html",
            json!({
                "values": { "id": existing.id, "name": name, "description": description.clone().unwrap_or_default() },
                "error": msg, "is_edit": true, "ws": cx.ws
            }),
        )
    };
    if name.is_empty() || name.chars().count() > 60 {
        return fail("Folder name must be 1-60 characters.");
    }
    if let Some(d) = &description {
        if d.chars().count() > 200 {
            return fail("Description must be 200 characters or fewer.");
        }
    }
    let folders = workspace_folders(&state.db, &cx.ws.id);
    if folders
        .iter()
        .any(|f| f.id != existing.id && f.name.eq_ignore_ascii_case(&name))
    {
        return fail("A folder with that name already exists.");
    }
    state.db.with(|c| {
        c.execute(
            "UPDATE folders SET name = ?1, description = ?2, updated_at = ?3 WHERE id = ?4 AND workspace_id = ?5",
            rusqlite::params![name, description, now_ms(), id, cx.ws.id],
        )
    })?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "Folder updated."))
    } else {
        Ok(redirect_response(&format!("/{slug}/folders"), Some(("success", "Folder updated.")), Some(&headers)))
    }
}

pub async fn folder_delete(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/folders"))?;
    state
        .db
        .with(|c| c.execute("DELETE FROM folders WHERE id = ?1 AND workspace_id = ?2", rusqlite::params![id, cx.ws.id]))?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "Folder deleted. Its links were moved to All links."))
    } else {
        Ok(redirect_response(&format!("/{slug}/folders"), Some(("success", "Folder deleted.")), Some(&headers)))
    }
}

// ───────────────────────────── UTM templates ─────────────────────────────

pub async fn utm_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/utm"))?;
    let templates = workspace_utm_templates(&state.db, &cx.ws.id);
    let extra = json!({ "templates": templates, "active_nav": "utm" });
    render_app(&state, &headers, &cx, "links", "UTM Templates", "utm/index.html", extra)
}

fn utm_values(u: Option<&UtmTemplate>) -> serde_json::Value {
    json!({
        "id": u.map(|x| x.id.clone()),
        "name": u.map(|x| x.name.clone()).unwrap_or_default(),
        "utm_source": u.and_then(|x| x.utm_source.clone()).unwrap_or_default(),
        "utm_medium": u.and_then(|x| x.utm_medium.clone()).unwrap_or_default(),
        "utm_campaign": u.and_then(|x| x.utm_campaign.clone()).unwrap_or_default(),
        "utm_term": u.and_then(|x| x.utm_term.clone()).unwrap_or_default(),
        "utm_content": u.and_then(|x| x.utm_content.clone()).unwrap_or_default(),
        "ref": u.and_then(|x| x.ref_param.clone()).unwrap_or_default(),
    })
}

pub async fn utm_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/utm"))?;
    let existing = q_get(&q, "id").and_then(|id| find_utm(&state, &cx.ws.id, &id));
    render_partial(
        &state,
        "modals/utm.html",
        json!({ "values": utm_values(existing.as_ref()), "error": null, "is_edit": existing.is_some(), "ws": cx.ws }),
    )
}

fn parse_utm_form(form: &FormData) -> serde_json::Value {
    json!({
        "id": form.trimmed("id"),
        "name": form.str("name").trim(),
        "utm_source": form.str("utm_source").trim(),
        "utm_medium": form.str("utm_medium").trim(),
        "utm_campaign": form.str("utm_campaign").trim(),
        "utm_term": form.str("utm_term").trim(),
        "utm_content": form.str("utm_content").trim(),
        "ref": form.str("ref").trim(),
    })
}

fn validate_utm_fields(values: &serde_json::Value) -> Result<(), String> {
    for key in ["utm_source", "utm_medium", "utm_campaign", "utm_term", "utm_content", "ref"] {
        if let Some(v) = values.get(key).and_then(|v| v.as_str()) {
            if v.chars().count() > 255 {
                return Err(format!("{key} must be 255 characters or fewer."));
            }
        }
    }
    Ok(())
}

pub async fn utm_create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/utm"))?;
    let values = parse_utm_form(&form);
    let name = values["name"].as_str().unwrap_or("").to_string();
    let fail = |msg: &str, vals: &serde_json::Value| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/utm.html",
            json!({ "values": vals, "error": msg, "is_edit": false, "ws": cx.ws }),
        )
    };
    if name.is_empty() || name.chars().count() > 60 {
        return fail("Template name must be 1-60 characters.", &values);
    }
    if let Err(e) = validate_utm_fields(&values) {
        return fail(&e, &values);
    }
    let existing = workspace_utm_templates(&state.db, &cx.ws.id);
    let limits = plan_limits(&cx.ws.plan);
    if existing.len() as i64 >= limits.utm_templates {
        return fail(&format!("You've reached your plan's UTM template limit ({}).", limits.utm_templates), &values);
    }
    if existing.iter().any(|t| t.name.eq_ignore_ascii_case(&name)) {
        return fail("A template with that name already exists.", &values);
    }
    let id = new_id("utm");
    let now = now_ms();
    let get = |k: &str| -> Option<String> {
        values
            .get(k)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    state.db.with(|c| {
        c.execute(
            "INSERT INTO utm_templates (id, workspace_id, name, utm_source, utm_medium, utm_campaign, utm_term, utm_content, ref_param, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)",
            rusqlite::params![
                id, cx.ws.id, name,
                get("utm_source"), get("utm_medium"), get("utm_campaign"), get("utm_term"), get("utm_content"), get("ref"),
                now
            ],
        )
    })?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "UTM template created."))
    } else {
        Ok(redirect_response(&format!("/{slug}/utm"), Some(("success", "UTM template created.")), Some(&headers)))
    }
}

pub async fn utm_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/utm"))?;
    let Some(existing) = find_utm(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That template doesn't exist."));
    };
    let mut values = parse_utm_form(&form);
    if let Some(obj) = values.as_object_mut() {
        obj.insert("id".into(), json!(existing.id));
    }
    let name = values["name"].as_str().unwrap_or("").to_string();
    let fail = |msg: &str, vals: &serde_json::Value| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/utm.html",
            json!({ "values": vals, "error": msg, "is_edit": true, "ws": cx.ws }),
        )
    };
    if name.is_empty() || name.chars().count() > 60 {
        return fail("Template name must be 1-60 characters.", &values);
    }
    if let Err(e) = validate_utm_fields(&values) {
        return fail(&e, &values);
    }
    let templates = workspace_utm_templates(&state.db, &cx.ws.id);
    if templates
        .iter()
        .any(|t| t.id != existing.id && t.name.eq_ignore_ascii_case(&name))
    {
        return fail("A template with that name already exists.", &values);
    }
    let get = |k: &str| -> Option<String> {
        values
            .get(k)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    state.db.with(|c| {
        c.execute(
            "UPDATE utm_templates SET name=?1, utm_source=?2, utm_medium=?3, utm_campaign=?4, utm_term=?5, utm_content=?6, ref_param=?7, updated_at=?8
             WHERE id=?9 AND workspace_id=?10",
            rusqlite::params![
                name,
                get("utm_source"), get("utm_medium"), get("utm_campaign"), get("utm_term"), get("utm_content"), get("ref"),
                now_ms(), id, cx.ws.id
            ],
        )
    })?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "UTM template updated."))
    } else {
        Ok(redirect_response(&format!("/{slug}/utm"), Some(("success", "UTM template updated.")), Some(&headers)))
    }
}

pub async fn utm_delete(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/utm"))?;

    state
        .db
        .with(|c| c.execute("DELETE FROM utm_templates WHERE id = ?1 AND workspace_id = ?2", rusqlite::params![id, cx.ws.id]))?;
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", "UTM template deleted."))
    } else {
        Ok(redirect_response(&format!("/{slug}/utm"), Some(("success", "UTM template deleted.")), Some(&headers)))
    }
}
