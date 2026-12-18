//! User groups and multi-workspace access.
//!
//! Users can organise teammates into named groups (managed under Account →
//! Groups). Granting a group access to a workspace adds all current group
//! members to that workspace with the chosen role. Membership changes are
//! reconciled automatically: adding a user to a group grants them access to
//! every workspace the group can access; removing them (or revoking/deleting
//! the group) revokes access that was only granted through that group.
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use crate::dbapi::{OptionalExtension, Transaction};
use serde_json::json;

use crate::models::{GroupMember, GroupWorkspace, UserGroup, WorkspaceGroupGrant};
use crate::util::*;

use super::common::*;
use super::SharedState;

// ───────────────────────────── reconciliation ─────────────────────────────

/// A membership only exists because of `lost_group_id`; either fall back to
/// another granted group the user belongs to, or revoke the membership.
fn reconcile_membership_after_group_loss(
    tx: &Transaction,
    workspace_id: &str,
    user_id: &str,
    lost_group_id: &str,
) -> crate::dbapi::Result<()> {
    let row: Option<Option<String>> = tx
        .query_row(
            "SELECT via_group_id FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
            crate::dbapi::params![workspace_id, user_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(via) = row else { return Ok(()) };
    // Direct members and members granted through another group stay untouched.
    if via.as_deref() != Some(lost_group_id) {
        return Ok(());
    }
    let alt: Option<(String, String)> = tx
        .query_row(
            "SELECT wg.group_id, wg.role
             FROM workspace_groups wg
             JOIN user_group_members ugm ON ugm.group_id = wg.group_id
             WHERE wg.workspace_id = ?1 AND ugm.user_id = ?2 AND wg.group_id != ?3
             ORDER BY wg.created_at ASC LIMIT 1",
            crate::dbapi::params![workspace_id, user_id, lost_group_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match alt {
        Some((group_id, role)) => {
            tx.execute(
                "UPDATE workspace_members SET role = ?1, via_group_id = ?2 WHERE workspace_id = ?3 AND user_id = ?4",
                crate::dbapi::params![role, group_id, workspace_id, user_id],
            )?;
        }
        None => {
            tx.execute(
                "DELETE FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
                crate::dbapi::params![workspace_id, user_id],
            )?;
        }
    }
    Ok(())
}

/// Add a user to a group and grant them access to workspaces the group can access.
fn add_member_to_group(state: &SharedState, group_id: &str, user_id: &str) -> crate::dbapi::Result<usize> {
    state.db.tx(|tx| {
        tx.execute(
            "INSERT OR IGNORE INTO user_group_members (group_id, user_id, created_at) VALUES (?1, ?2, ?3)",
            crate::dbapi::params![group_id, user_id, now_ms()],
        )?;
        let grants: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT workspace_id, role FROM workspace_groups WHERE group_id = ?1 ORDER BY created_at ASC",
            )?;
            let rows = stmt.query_map([group_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<crate::dbapi::Result<Vec<_>>>()?
        };
        let now = now_ms();
        for (workspace_id, role) in &grants {
            let exists: i64 = tx.query_row(
                "SELECT COUNT(*) FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
                crate::dbapi::params![workspace_id, user_id],
                |r| r.get(0),
            )?;
            if exists == 0 {
                tx.execute(
                    "INSERT INTO workspace_members (workspace_id, user_id, role, created_at, via_group_id) VALUES (?1, ?2, ?3, ?4, ?5)",
                    crate::dbapi::params![workspace_id, user_id, role, now, group_id],
                )?;
            }
        }
        Ok(grants.len())
    })
}

fn remove_member_from_group(state: &SharedState, group_id: &str, user_id: &str) -> crate::dbapi::Result<()> {
    state.db.tx(|tx| {
        tx.execute(
            "DELETE FROM user_group_members WHERE group_id = ?1 AND user_id = ?2",
            crate::dbapi::params![group_id, user_id],
        )?;
        let workspaces: Vec<String> = {
            let mut stmt = tx.prepare("SELECT workspace_id FROM workspace_groups WHERE group_id = ?1")?;
            let rows = stmt.query_map([group_id], |r| r.get::<_, String>(0))?;
            rows.collect::<crate::dbapi::Result<Vec<_>>>()?
        };
        for ws_id in &workspaces {
            reconcile_membership_after_group_loss(tx, ws_id, user_id, group_id)?;
        }
        Ok(())
    })
}

fn grant_group_to_workspace(
    state: &SharedState,
    workspace_id: &str,
    group_id: &str,
    role: &str,
) -> crate::dbapi::Result<usize> {
    state.db.tx(|tx| {
        let now = now_ms();
        tx.execute(
            "INSERT INTO workspace_groups (workspace_id, group_id, role, created_at) VALUES (?1, ?2, ?3, ?4)",
            crate::dbapi::params![workspace_id, group_id, role, now],
        )?;
        let members: Vec<String> = {
            let mut stmt = tx.prepare("SELECT user_id FROM user_group_members WHERE group_id = ?1")?;
            let rows = stmt.query_map([group_id], |r| r.get::<_, String>(0))?;
            rows.collect::<crate::dbapi::Result<Vec<_>>>()?
        };
        let mut added = 0usize;
        for user_id in &members {
            let exists: i64 = tx.query_row(
                "SELECT COUNT(*) FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
                crate::dbapi::params![workspace_id, user_id],
                |r| r.get(0),
            )?;
            if exists == 0 {
                tx.execute(
                    "INSERT INTO workspace_members (workspace_id, user_id, role, created_at, via_group_id) VALUES (?1, ?2, ?3, ?4, ?5)",
                    crate::dbapi::params![workspace_id, user_id, role, now, group_id],
                )?;
                added += 1;
            }
        }
        Ok(added)
    })
}

fn revoke_group_from_workspace(state: &SharedState, workspace_id: &str, group_id: &str) -> crate::dbapi::Result<()> {
    state.db.tx(|tx| {
        tx.execute(
            "DELETE FROM workspace_groups WHERE workspace_id = ?1 AND group_id = ?2",
            crate::dbapi::params![workspace_id, group_id],
        )?;
        let users: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT user_id FROM workspace_members WHERE workspace_id = ?1 AND via_group_id = ?2",
            )?;
            let rows = stmt.query_map(crate::dbapi::params![workspace_id, group_id], |r| r.get::<_, String>(0))?;
            rows.collect::<crate::dbapi::Result<Vec<_>>>()?
        };
        for user_id in &users {
            reconcile_membership_after_group_loss(tx, workspace_id, user_id, group_id)?;
        }
        Ok(())
    })
}

fn delete_group_reconcile(state: &SharedState, group_id: &str) -> crate::dbapi::Result<()> {
    state.db.tx(|tx| {
        let grants: Vec<String> = {
            let mut stmt = tx.prepare("SELECT workspace_id FROM workspace_groups WHERE group_id = ?1")?;
            let rows = stmt.query_map([group_id], |r| r.get::<_, String>(0))?;
            rows.collect::<crate::dbapi::Result<Vec<_>>>()?
        };
        let members: Vec<String> = {
            let mut stmt = tx.prepare("SELECT user_id FROM user_group_members WHERE group_id = ?1")?;
            let rows = stmt.query_map([group_id], |r| r.get::<_, String>(0))?;
            rows.collect::<crate::dbapi::Result<Vec<_>>>()?
        };
        for ws_id in &grants {
            for user_id in &members {
                reconcile_membership_after_group_loss(tx, ws_id, user_id, group_id)?;
            }
        }
        // Clear any remaining references then remove the group (cascades members/groups).
        tx.execute(
            "UPDATE workspace_members SET via_group_id = NULL WHERE via_group_id = ?1",
            [group_id],
        )?;
        tx.execute("DELETE FROM user_groups WHERE id = ?1", [group_id])?;
        Ok(())
    })
}

// ───────────────────────────── queries ─────────────────────────────

pub fn user_groups_for_owner(state: &SharedState, owner_id: &str) -> Vec<UserGroup> {
    let base: Vec<(String, String, String, Option<String>, i64, i64)> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT id, owner_user_id, name, description, created_at, updated_at
                 FROM user_groups WHERE owner_user_id = ?1 ORDER BY name COLLATE NOCASE",
            )?;
            let rows = stmt.query_map([owner_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })?;
            rows.collect()
        })
        .unwrap_or_default();

    base.into_iter()
        .map(|(id, owner_user_id, name, description, created_at, updated_at)| {
            let members: Vec<GroupMember> = state
                .db
                .with(|c| {
                    let mut stmt = c.prepare(
                        "SELECT u.id, u.name, u.email, u.avatar_url, ugm.created_at
                         FROM user_group_members ugm JOIN users u ON u.id = ugm.user_id
                         WHERE ugm.group_id = ?1 ORDER BY u.name COLLATE NOCASE",
                    )?;
                    let rows = stmt.query_map([&id], |r| {
                        Ok(GroupMember {
                            user_id: r.get(0)?,
                            name: r.get(1)?,
                            email: r.get(2)?,
                            avatar_url: r.get(3)?,
                            created_at: r.get(4)?,
                        })
                    })?;
                    rows.collect()
                })
                .unwrap_or_default();
            let workspaces: Vec<GroupWorkspace> = state
                .db
                .with(|c| {
                    let mut stmt = c.prepare(
                        "SELECT w.id, w.name, w.slug, wg.role
                         FROM workspace_groups wg JOIN workspaces w ON w.id = wg.workspace_id
                         WHERE wg.group_id = ?1 ORDER BY w.name COLLATE NOCASE",
                    )?;
                    let rows = stmt.query_map([&id], |r| {
                        Ok(GroupWorkspace {
                            workspace_id: r.get(0)?,
                            name: r.get(1)?,
                            slug: r.get(2)?,
                            role: r.get(3)?,
                        })
                    })?;
                    rows.collect()
                })
                .unwrap_or_default();
            UserGroup {
                id,
                owner_user_id,
                name,
                description,
                created_at,
                updated_at,
                member_count: members.len() as i64,
                workspace_count: workspaces.len() as i64,
                members,
                workspaces,
            }
        })
        .collect()
}

fn find_owned_group(state: &SharedState, owner_id: &str, group_id: &str) -> Option<UserGroup> {
    user_groups_for_owner(state, owner_id)
        .into_iter()
        .find(|g| g.id == group_id)
}

/// Groups granted access to a workspace, for the Members page.
pub fn workspace_group_grants(state: &SharedState, workspace_id: &str, viewer_id: &str) -> Vec<WorkspaceGroupGrant> {
    state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT g.id, g.name, g.description, wg.role, g.owner_user_id, u.name,
                        (SELECT COUNT(*) FROM user_group_members ugm WHERE ugm.group_id = g.id) AS member_count
                 FROM workspace_groups wg
                 JOIN user_groups g ON g.id = wg.group_id
                 JOIN users u ON u.id = g.owner_user_id
                 WHERE wg.workspace_id = ?1
                 ORDER BY g.name COLLATE NOCASE",
            )?;
            let rows = stmt.query_map([workspace_id], |r| {
                let owner_id: String = r.get(4)?;
                Ok(WorkspaceGroupGrant {
                    group_id: r.get(0)?,
                    name: r.get(1)?,
                    description: r.get(2)?,
                    role: r.get(3)?,
                    member_count: r.get(6)?,
                    owner_name: r.get(5)?,
                    owned_by_me: owner_id == viewer_id,
                })
            })?;
            rows.collect()
        })
        .unwrap_or_default()
}

/// Groups owned by the acting user that are not yet granted to this workspace.
pub fn available_groups_for_workspace(state: &SharedState, workspace_id: &str, owner_id: &str) -> Vec<UserGroup> {
    let granted: Vec<String> = state
        .db
        .with(|c| {
            let mut stmt = c.prepare("SELECT group_id FROM workspace_groups WHERE workspace_id = ?1")?;
            let rows = stmt.query_map([workspace_id], |r| r.get::<_, String>(0))?;
            rows.collect()
        })
        .unwrap_or_default();
    user_groups_for_owner(state, owner_id)
        .into_iter()
        .filter(|g| !granted.contains(&g.id))
        .collect()
}

// ───────────────────────────── account: group management ─────────────────────────────

pub async fn account_groups_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/groups")?;
    let groups = user_groups_for_owner(&state, &user.id);
    let extra = json!({
        "active_nav": "account_groups",
        "groups": groups,
        "group_count": groups.len(),
    });
    render_account(&state, &headers, &user, "Groups", "account/groups.html", extra)
}

pub async fn group_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/groups")?;
    let existing = q_get(&q, "id").and_then(|id| find_owned_group(&state, &user.id, &id));
    let values = json!({
        "id": existing.as_ref().map(|g| g.id.clone()),
        "name": existing.as_ref().map(|g| g.name.clone()).unwrap_or_default(),
        "description": existing.as_ref().and_then(|g| g.description.clone()).unwrap_or_default(),
    });
    render_partial(
        &state,
        "modals/group.html",
        json!({ "values": values, "error": null, "is_edit": existing.is_some() }),
    )
}

fn group_respond(headers: &HeaderMap, kind: &str, msg: &str) -> Response {
    if headers.contains_key("hx-request") {
        hx_refresh(headers, kind, msg)
    } else {
        redirect_response("/account/groups", Some((kind, msg)), Some(headers))
    }
}

pub async fn group_create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    form: FormData,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/groups")?;
    let name = form.str("name").trim().to_string();
    let description = form.trimmed("description");
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/group.html",
            json!({
                "values": { "id": null, "name": name, "description": description.clone().unwrap_or_default() },
                "error": msg, "is_edit": false
            }),
        )
    };
    if name.is_empty() || name.chars().count() > 60 {
        return fail("Group name must be 1-60 characters.");
    }
    if let Some(d) = &description {
        if d.chars().count() > 200 {
            return fail("Description must be 200 characters or fewer.");
        }
    }
    let existing = user_groups_for_owner(&state, &user.id);
    if existing.iter().any(|g| g.name.eq_ignore_ascii_case(&name)) {
        return fail("You already have a group with that name.");
    }
    let id = new_id("grp");
    let now = now_ms();
    state.db.with(|c| {
        c.execute(
            "INSERT INTO user_groups (id, owner_user_id, name, description, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?5)",
            crate::dbapi::params![id, user.id, name, description, now],
        )
    })?;
    Ok(group_respond(&headers, "success", "Group created. Add members, then grant it access from a workspace's Members settings."))
}

pub async fn group_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/groups")?;
    let Some(existing) = find_owned_group(&state, &user.id, &id) else {
        return Err(AppError::not_found("That group doesn't exist."));
    };
    let name = form.str("name").trim().to_string();
    let description = form.trimmed("description");
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/group.html",
            json!({
                "values": { "id": existing.id, "name": name, "description": description.clone().unwrap_or_default() },
                "error": msg, "is_edit": true
            }),
        )
    };
    if name.is_empty() || name.chars().count() > 60 {
        return fail("Group name must be 1-60 characters.");
    }
    if let Some(d) = &description {
        if d.chars().count() > 200 {
            return fail("Description must be 200 characters or fewer.");
        }
    }
    let groups = user_groups_for_owner(&state, &user.id);
    if groups.iter().any(|g| g.id != existing.id && g.name.eq_ignore_ascii_case(&name)) {
        return fail("You already have a group with that name.");
    }
    state.db.with(|c| {
        c.execute(
            "UPDATE user_groups SET name = ?1, description = ?2, updated_at = ?3 WHERE id = ?4 AND owner_user_id = ?5",
            crate::dbapi::params![name, description, now_ms(), id, user.id],
        )
    })?;
    Ok(group_respond(&headers, "success", "Group updated."))
}

pub async fn group_delete(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/groups")?;
    if find_owned_group(&state, &user.id, &id).is_none() {
        return Err(AppError::not_found("That group doesn't exist."));
    }
    delete_group_reconcile(&state, &id)?;
    Ok(group_respond(
        &headers,
        "success",
        "Group deleted. Access that was granted only through this group was revoked.",
    ))
}

pub async fn group_add_member(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/groups")?;
    let Some(group) = find_owned_group(&state, &user.id, &id) else {
        return Err(AppError::not_found("That group doesn't exist."));
    };
    let email = form.str("email").trim().to_ascii_lowercase();
    if !valid_email(&email) {
        return Ok(group_respond(&headers, "error", "Enter a valid email address."));
    }
    let target: Option<(String, String)> = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT id, name FROM users WHERE email = ?1 COLLATE NOCASE",
                [&email],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some((target_id, target_name)) = target else {
        return Ok(group_respond(
            &headers,
            "error",
            "No UniGo user has that email address. They need an account first (or invite them to a workspace).",
        ));
    };
    if group.members.iter().any(|m| m.user_id == target_id) {
        return Ok(group_respond(&headers, "error", &format!("{target_name} is already in this group.")));
    }
    let grants = add_member_to_group(&state, &id, &target_id)?;
    let msg = if grants > 0 {
        format!("{target_name} was added to the group and now has access to {grants} workspace(s).")
    } else {
        format!("{target_name} was added to the group. It isn't granted access to any workspace yet.")
    };
    Ok(group_respond(&headers, "success", &msg))
}

pub async fn group_remove_member(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((id, user_id)): Path<(String, String)>,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/groups")?;
    let Some(group) = find_owned_group(&state, &user.id, &id) else {
        return Err(AppError::not_found("That group doesn't exist."));
    };
    if !group.members.iter().any(|m| m.user_id == user_id) {
        return Ok(group_respond(&headers, "error", "That user isn't in this group."));
    }
    remove_member_from_group(&state, &id, &user_id)?;
    Ok(group_respond(
        &headers,
        "success",
        "Member removed from the group. Workspace access granted only through this group was revoked.",
    ))
}

// ───────────────────────────── workspace: group grants ─────────────────────────────

pub async fn workspace_group_grant(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/members"))?;
    require_manager(&cx)?;
    let respond = |kind: &str, msg: &str| -> Response {
        if headers.contains_key("hx-request") {
            hx_refresh(&headers, kind, msg)
        } else {
            redirect_response(
                &format!("/{slug}/settings/members"),
                Some((kind, msg)),
                Some(&headers),
            )
        }
    };
    let group_id = form.str("group_id");
    let role = match form.str("role").as_str() {
        "admin" => {
            if !cx.role.is_owner() {
                return Ok(respond("error", "Only the workspace owner can grant admin access to a group."));
            }
            "admin"
        }
        _ => "member",
    };
    let Some(group) = find_owned_group(&state, &cx.user.id, &group_id) else {
        return Ok(respond(
            "error",
            "You can only grant groups that you own. Create or manage groups under Account → Groups.",
        ));
    };
    let already: bool = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM workspace_groups WHERE workspace_id = ?1 AND group_id = ?2",
                crate::dbapi::params![cx.ws.id, group_id],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n > 0)
        .unwrap_or(false);
    if already {
        return Ok(respond("error", &format!("The group “{}” already has access to this workspace.", group.name)));
    }
    let added = grant_group_to_workspace(&state, &cx.ws.id, &group_id, role)?;
    let msg = format!(
        "Group “{}” granted {} access ({} new member(s) added).",
        group.name, role, added
    );
    Ok(respond("success", &msg))
}

pub async fn workspace_group_revoke(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, group_id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/settings/members"))?;
    require_manager(&cx)?;
    let respond = |kind: &str, msg: &str| -> Response {
        if headers.contains_key("hx-request") {
            hx_refresh(&headers, kind, msg)
        } else {
            redirect_response(
                &format!("/{slug}/settings/members"),
                Some((kind, msg)),
                Some(&headers),
            )
        }
    };
    let info: Option<(String, String)> = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT g.name, g.owner_user_id FROM workspace_groups wg JOIN user_groups g ON g.id = wg.group_id
                 WHERE wg.workspace_id = ?1 AND wg.group_id = ?2",
                crate::dbapi::params![cx.ws.id, group_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some((group_name, owner_id)) = info else {
        return Ok(respond("error", "That group doesn't have access to this workspace."));
    };
    if !cx.role.is_owner() && owner_id != cx.user.id {
        return Ok(respond(
            "error",
            "Only the workspace owner or the group's owner can revoke this group's access.",
        ));
    }
    revoke_group_from_workspace(&state, &cx.ws.id, &group_id)?;
    Ok(respond(
        "success",
        &format!("Group “{group_name}” access revoked. Members added only through it were removed."),
    ))
}
