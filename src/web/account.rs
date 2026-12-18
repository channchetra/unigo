//! The signed-in user's account settings.
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use crate::dbapi::OptionalExtension;
use serde_json::json;

use crate::auth;
use crate::util::*;

use super::common::*;
use super::SharedState;

pub async fn account_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/settings")?;
    let workspaces = user_workspaces(&state.db, &user.id);
    let extra = json!({
        "active_nav": "account_general",
        "form": {
            "name": user.name,
            "email": user.email,
            "avatar_url": user.avatar_url.clone().unwrap_or_default(),
        },
        "errors": [],
        "app_url": app_url(&state, &headers),
        "workspaces_count": workspaces.len(),
        "member_since": user.created_at,
    });
    render_account(&state, &headers, &user, "Account", "account/settings.html", extra)
}

pub async fn account_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    form: FormData,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/settings")?;
    let name = form.str("name").trim().to_string();
    let email = form.str("email").trim().to_ascii_lowercase();
    let avatar_raw = form.trimmed("avatar_url");
    let mut errors: Vec<String> = Vec::new();
    if name.is_empty() || name.chars().count() > 80 {
        errors.push("Name must be 1-80 characters.".into());
    }
    if !valid_email(&email) {
        errors.push("Enter a valid email address.".into());
    }
    let avatar_url = match &avatar_raw {
        None => None,
        Some(v) => match normalize_url(v) {
            Ok(u) => Some(u),
            Err(e) => {
                errors.push(format!("Avatar URL: {e}"));
                None
            }
        },
    };
    if errors.is_empty() {
        let taken: bool = state
            .db
            .with(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM users WHERE email = ?1 COLLATE NOCASE AND id != ?2",
                    crate::dbapi::params![email, user.id],
                    |r| r.get::<_, i64>(0),
                )
            })
            .map(|n| n > 0)
            .unwrap_or(false);
        if taken {
            errors.push("That email address is already in use.".into());
        }
    }
    if !errors.is_empty() {
        let extra = json!({
            "active_nav": "account_general",
            "form": { "name": name, "email": email, "avatar_url": avatar_raw.unwrap_or_default() },
            "errors": errors,
            "app_url": app_url(&state, &headers),
            "workspaces_count": user_workspaces(&state.db, &user.id).len(),
            "member_since": user.created_at,
        });
        return render_account(&state, &headers, &user, "Account", "account/settings.html", extra);
    }
    state.db.with(|c| {
        c.execute(
            "UPDATE users SET name = ?1, email = ?2, avatar_url = ?3 WHERE id = ?4",
            crate::dbapi::params![name, email, avatar_url, user.id],
        )
    })?;
    let dest = "/account/settings";
    Ok(if headers.contains_key("hx-request") {
        hx_redirect(&headers, dest, Some(("success", "Account updated.")))
    } else {
        redirect_response(dest, Some(("success", "Account updated.")), Some(&headers))
    })
}

pub async fn password_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    form: FormData,
) -> AppResult<Response> {
    let user = require_user(&state, &headers, "/account/settings")?;
    let current_password = form.str("current_password");
    let new_password = form.str("new_password");
    let confirm_password = form.str("confirm_password");
    let fail = |msg: &str| -> AppResult<Response> {
        Ok(if headers.contains_key("hx-request") {
            hx_refresh(&headers, "error", msg)
        } else {
            redirect_response("/account/settings", Some(("error", msg)), Some(&headers))
        })
    };
    let stored: Option<String> = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT password_hash FROM users WHERE id = ?1",
                [&user.id],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some(stored) = stored else {
        return fail("Account not found.");
    };
    if !auth::verify_password(&current_password, &stored) {
        return fail("Your current password is incorrect.");
    }
    if new_password.len() < 8 {
        return fail("New password must be at least 8 characters.");
    }
    if new_password != confirm_password {
        return fail("New password and confirmation don't match.");
    }
    let Ok(hash) = auth::hash_password(&new_password) else {
        return fail("Could not secure the new password.");
    };
    let current_token_hash = auth::cookie_value(&headers, auth::SESSION_COOKIE).map(|t| sha256_hex(t.as_bytes()));
    state.db.tx(|tx| {
        tx.execute(
            "UPDATE users SET password_hash = ?1 WHERE id = ?2",
            crate::dbapi::params![hash, user.id],
        )?;
        if let Some(current_hash) = &current_token_hash {
            tx.execute(
                "DELETE FROM sessions WHERE user_id = ?1 AND token_hash != ?2",
                crate::dbapi::params![user.id, current_hash],
            )?;
        }
        Ok(())
    })?;
    Ok(if headers.contains_key("hx-request") {
        hx_refresh(&headers, "success", "Password updated. Other sessions were signed out.")
    } else {
        redirect_response(
            "/account/settings",
            Some(("success", "Password updated. Other sessions were signed out.")),
            Some(&headers),
        )
    })
}
