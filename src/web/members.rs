//! Workspace members and shareable invite links.
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use rusqlite::OptionalExtension;
use serde_json::json;

use crate::models::{Invite, Member, Role};
use crate::plans::plan_limits;
use crate::util::*;

use super::common::*;
use super::SharedState;

pub fn workspace_members(state: &SharedState, ws_id: &str) -> Vec<Member> {
    state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT u.id AS user_id, u.name, u.email, u.avatar_url, m.role, m.created_at
                 FROM workspace_members m JOIN users u ON u.id = m.user_id
                 WHERE m.workspace_id = ?1 ORDER BY m.created_at ASC",
            )?;
            let rows = stmt.query_map([ws_id], |r| {
                Ok(Member {
                    user_id: r.get("user_id")?,
                    name: r.get("name")?,
                    email: r.get("email")?,
                    avatar_url: r.get("avatar_url")?,
                    role: crate::models::parse_role(&r.get::<_, String>("role")?),
                    created_at: r.get("created_at")?,
                })
            })?;
            rows.collect()
        })
        .unwrap_or_default()
}

pub fn workspace_invites(state: &SharedState, ws_id: &str) -> Vec<Invite> {
    let now = now_ms();
    state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT id, workspace_id, code, email, role, created_at, expires_at
                 FROM workspace_invites
                 WHERE workspace_id = ?1 AND accepted_at IS NULL AND (expires_at IS NULL OR expires_at > ?2)
                 ORDER BY created_at DESC",
            )?;
            let rows = stmt.query_map(rusqlite::params![ws_id, now], |r| {
                Ok(Invite {
                    id: r.get("id")?,
                    workspace_id: r.get("workspace_id")?,
                    code: r.get("code")?,
                    email: r.get("email")?,
                    role: crate::models::parse_role(&r.get::<_, String>("role")?),
                    created_at: r.get("created_at")?,
                    expires_at: r.get("expires_at")?,
                })
            })?;
            rows.collect()
        })
        .unwrap_or_default()
}

pub async fn members_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/members"))?;
    let members = workspace_members(&state, &cx.ws.id);
    let invites = workspace_invites(&state, &cx.ws.id);
    let limit = plan_limits(&cx.ws.plan).members;
    let extra = json!({
        "members": members,
        "invites": invites,
        "member_limit": limit,
        "is_manager": cx.role.can_manage(),
        "is_owner": cx.role.is_owner(),
        "active_nav": "settings_members",
        "app_url": app_url(&state, &headers),
    });
    render_app(
        &state,
        &headers,
        &cx,
        "workspaceSettings",
        "Members",
        "settings/members.html",
        extra,
    )
}

pub async fn invite_create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/members"))?;
    require_manager(&cx)?;
    let email = form.trimmed("email").map(|e| e.to_ascii_lowercase());
    let role = match form.str("role").as_str() {
        "admin" => {
            if !cx.role.is_owner() {
                return Ok(respond(&headers, &slug, "error", "Only the workspace owner can invite admins."));
            }
            Role::Admin
        }
        _ => Role::Member,
    };
    if let Some(e) = &email {
        if !valid_email(e) {
            return Ok(respond(&headers, &slug, "error", "Enter a valid email address or leave it blank."));
        }
    }
    let id = new_id("inv");
    let code = random_string(ALPHABET_BASE62, 22);
    let now = now_ms();
    let expires_at = now + 7 * 24 * 3600 * 1000;
    state.db.with(|c| {
        c.execute(
            "INSERT INTO workspace_invites (id, workspace_id, code, email, role, created_by, created_at, expires_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            rusqlite::params![id, cx.ws.id, code, email, role.as_str(), cx.user.id, now, expires_at],
        )
    })?;
    Ok(respond(&headers, &slug, "success", "Invite link created — copy it and share it with your teammate."))
}

pub async fn invite_revoke(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/members"))?;
    require_manager(&cx)?;
    state.db.with(|c| {
        c.execute(
            "DELETE FROM workspace_invites WHERE id = ?1 AND workspace_id = ?2",
            rusqlite::params![id, cx.ws.id],
        )
    })?;
    Ok(respond(&headers, &slug, "success", "Invite revoked."))
}

pub async fn member_role(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, user_id)): Path<(String, String)>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/members"))?;
    require_owner(&cx)?;
    let role = match form.str("role").as_str() {
        "admin" => Role::Admin,
        "member" => Role::Member,
        _ => return Ok(respond(&headers, &slug, "error", "Invalid role.")),
    };
    let current: Option<String> = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT role FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
                rusqlite::params![cx.ws.id, user_id],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten();
    match current.as_deref() {
        None => Ok(respond(&headers, &slug, "error", "That member isn't part of this workspace.")),
        Some("owner") => Ok(respond(&headers, &slug, "error", "The workspace owner's role can't be changed.")),
        Some(_) => {
            state.db.with(|c| {
                c.execute(
                    "UPDATE workspace_members SET role = ?1 WHERE workspace_id = ?2 AND user_id = ?3",
                    rusqlite::params![role.as_str(), cx.ws.id, user_id],
                )
            })?;
            Ok(respond(&headers, &slug, "success", "Member role updated."))
        }
    }
}

pub async fn member_remove(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, user_id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/members"))?;
    require_manager(&cx)?;
    let current: Option<String> = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT role FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
                rusqlite::params![cx.ws.id, user_id],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some(current_role) = current else {
        return Ok(respond(&headers, &slug, "error", "That member isn't part of this workspace."));
    };
    if current_role == "owner" {
        return Ok(respond(&headers, &slug, "error", "The workspace owner can't be removed."));
    }
    if !cx.role.is_owner() && current_role != "member" {
        return Ok(respond(&headers, &slug, "error", "Only the owner can remove admins."));
    }
    state.db.with(|c| {
        c.execute(
            "DELETE FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
            rusqlite::params![cx.ws.id, user_id],
        )
    })?;
    Ok(respond(&headers, &slug, "success", "Member removed from the workspace."))
}

fn respond(headers: &HeaderMap, slug: &str, kind: &str, msg: &str) -> Response {
    if headers.contains_key("hx-request") {
        hx_refresh(headers, kind, msg)
    } else {
        redirect_response(
            &format!("/{slug}/settings/members"),
            Some((kind, msg)),
            Some(headers),
        )
    }
}
