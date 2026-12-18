//! Workspace creation and the workspace switcher modal.
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use crate::db::Db;
use crate::models::Workspace;
use crate::util::{now_ms, slugify};

use super::common::*;
use super::SharedState;

/// Create a workspace owned by `user_id`, generating a unique slug.
pub fn create_workspace(
    db: &Db,
    user_id: &str,
    name: &str,
    plan: &str,
    default_domain: &str,
) -> Result<Workspace, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err("Workspace name must be 1-60 characters.".into());
    }
    let base = slugify(name);
    let now = now_ms();
    db.tx(|tx| {
        // Find an available slug.
        let mut slug = base.clone();
        let mut n = 2;
        loop {
            let cleaned = if slug.len() < 2 {
                format!("ws-{slug}")
            } else {
                slug.clone()
            };
            let reserved = crate::util::RESERVED_WORKSPACE_SLUGS.contains(&cleaned.as_str());
            let exists: i64 = tx.query_row(
                "SELECT COUNT(*) FROM workspaces WHERE slug = ?1 COLLATE NOCASE",
                [&cleaned],
                |r| r.get(0),
            )?;
            let link_conflict: i64 = tx.query_row(
                "SELECT COUNT(*) FROM links WHERE domain = ?1 AND key = ?2",
                rusqlite::params![default_domain, cleaned.to_ascii_lowercase()],
                |r| r.get(0),
            )?;
            if !reserved && exists == 0 && link_conflict == 0 {
                slug = cleaned;
                break;
            }
            slug = format!("{base}-{n}");
            n += 1;
        }
        let id = crate::util::new_id("ws");
        tx.execute(
            "INSERT INTO workspaces (id, name, slug, plan, primary_domain, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            rusqlite::params![id, name, slug, plan, default_domain, now],
        )?;
        tx.execute(
            "INSERT INTO workspace_members (workspace_id, user_id, role, created_at) VALUES (?1, ?2, 'owner', ?3)",
            rusqlite::params![id, user_id, now],
        )?;
        // Set as the user's default workspace if they don't have one yet.
        tx.execute(
            "UPDATE users SET default_workspace_id = ?1 WHERE id = ?2 AND default_workspace_id IS NULL",
            rusqlite::params![id, user_id],
        )?;
        Ok(Workspace {
            id,
            name: name.to_string(),
            slug,
            logo_url: None,
            plan: plan.to_string(),
            primary_domain: default_domain.to_string(),
            created_at: now,
            updated_at: now,
        })
    })
    .map_err(|e| format!("Could not create workspace: {e}"))
}

/// GET /workspaces/new — modal partial.
pub async fn new_modal(State(state): State<SharedState>, headers: HeaderMap) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/")?;
    let _ = user;
    render_partial(
        &state,
        "modals/workspace_new.html",
        json!({ "error": null, "name": "" }),
    )
}

/// POST /workspaces — create a workspace for the signed-in user.
pub async fn create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    form: FormData,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/")?;
    let name = form.str("name");
    let is_hx = headers.contains_key("hx-request");
    match create_workspace(
        &state.db,
        &user.id,
        &name,
        &state.config.default_plan,
        &state.config.default_domain,
    ) {
        Ok(ws) => {
            let dest = format!("/{}/links", ws.slug);
            if is_hx {
                Ok(hx_redirect(&headers, &dest, Some(("success", "Workspace created!"))))
            } else {
                Ok(redirect_response(
                    &dest,
                    Some(("success", "Workspace created!")),
                    Some(&headers),
                ))
            }
        }
        Err(msg) => render_partial(
            &state,
            "modals/workspace_new.html",
            json!({ "error": msg, "name": name }),
        ),
    }
}
