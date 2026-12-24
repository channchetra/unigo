//! Public pages: marketing landing page, login, registration and invites.
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use crate::dbapi::OptionalExtension;
use serde_json::json;
use std::net::SocketAddr;

use crate::auth;
use crate::util::*;

use super::common::*;
use super::SharedState;

// ───────────────────────────── signup policy helpers ─────────────────────────────

/// Whether at least one user account exists.
fn users_exist(state: &SharedState) -> bool {
    state
        .db
        .with(|c| c.query_row("SELECT EXISTS(SELECT 1 FROM users)", (), |r| r.get::<_, i64>(0)))
        .map(|n| n > 0)
        .unwrap_or(false)
}

/// Extract an invite code from a post-login/register `next` path such as
/// `/invites/<code>`. Only local invite paths are considered.
fn invite_code_from_next(next: &str) -> Option<String> {
    let path = next.trim();
    let rest = path.strip_prefix("/invites/")?;
    let code = rest.split(['?', '#', '/']).next().unwrap_or("");
    if code.len() < 8 || code.len() > 128 {
        return None;
    }
    if code
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Some(code.to_string())
    } else {
        None
    }
}

/// True when `next` points at a pending, unexpired workspace invite. Used to
/// allow invite-bound registration even when public signups are disabled.
fn invite_allows_signup(state: &SharedState, next: &str) -> bool {
    let Some(code) = invite_code_from_next(next) else {
        return false;
    };
    state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM workspace_invites
                 WHERE code = ?1 AND accepted_at IS NULL AND (expires_at IS NULL OR expires_at > ?2)",
                crate::dbapi::params![code, now_ms()],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n > 0)
        .unwrap_or(false)
}

// ───────────────────────────── landing page ─────────────────────────────

pub async fn landing(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    let user = current_user(&state, &headers);
    let dashboard_url = user
        .as_ref()
        .and_then(|u| default_workspace_slug(&state.db, u))
        .map(|slug| format!("/{slug}/links"));
    let page = q_get(&q, "page").unwrap_or_default();
    // Even when UNIGO_DISABLE_SIGNUPS=1, an empty database still exposes
    // sign-up so the first administrator can bootstrap the instance.
    let signups_closed = state.config.disable_signups && users_exist(&state);
    if state.config.disable_frontend && signups_closed {
        if let Some(url) = dashboard_url.clone() {
            return Ok(redirect_response(&url, None, Some(&headers)));
        }
        return Ok(redirect_response("/login", None, Some(&headers)));
    }
    let extra = json!({
        "user": user,
        "dashboard_url": dashboard_url,
        "default_domain": state.config.default_domain,
        "kv": state.kv.status(),
        "signups_disabled": signups_closed,
        "page": page,
    });
    render_full(&state, &headers, "landing.html", extra)
}

// ───────────────────────────── auth pages ─────────────────────────────

pub async fn login_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    if current_user(&state, &headers).is_some() {
        return Ok(redirect_response("/", None, None));
    }
    let error = match q_get(&q, "error").as_deref() {
        Some("invalid") => Some("Invalid email or password. Please try again."),
        Some("ratelimited") => Some("Too many login attempts. Please wait a moment and try again."),
        Some("signin_required") => Some("Please sign in to continue."),
        _ => None,
    };
    let next = q_get(&q, "next").unwrap_or_default();
    let has_users = users_exist(&state);
    let invite_ok = invite_allows_signup(&state, &next);
    let signups_closed = state.config.disable_signups && has_users && !invite_ok;
    let extra = json!({
        "user": null,
        "error": error,
        "next": next,
        "mode": "login",
        "email": q_get(&q, "email").unwrap_or_default(),
        "disable_signups": signups_closed,
        "needs_setup": !has_users,
        "invite_signup": invite_ok && state.config.disable_signups,
    });
    render_full(&state, &headers, "pages/login.html", extra)
}

pub async fn login_post(
    State(state): State<SharedState>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    form: FormData,
) -> AppResult<Response> {
    let email = form.str("email").trim().to_string();
    let password = form.str("password");
    let next = form.str("next");
    let ip = real_ip(&state, &headers, Some(addr));
    if !crate::ratelimit::allow_login(&state.kv, &ip).await {
        let mut loc = String::from("/login?error=ratelimited");
        if !next.is_empty() {
            loc.push_str("&next=");
            loc.push_str(&percent_encoding::utf8_percent_encode(&next, percent_encoding::NON_ALPHANUMERIC).to_string());
        }
        return Ok(redirect_response(&loc, None, None));
    }

    let row: Option<(String, String)> = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT id, password_hash FROM users WHERE email = ?1 COLLATE NOCASE",
                [&email],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })
        .ok()
        .flatten();

    let Some((user_id, password_hash)) = row else {
        let mut loc = format!("/login?error=invalid&email={}", url_encode(&email));
        if !next.is_empty() {
            loc.push_str(&format!("&next={}", url_encode(&next)));
        }
        return Ok(redirect_response(&loc, None, None));
    };
    if !auth::verify_password(&password, &password_hash) {
        let mut loc = format!("/login?error=invalid&email={}", url_encode(&email));
        if !next.is_empty() {
            loc.push_str(&format!("&next={}", url_encode(&next)));
        }
        return Ok(redirect_response(&loc, None, None));
    }

    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let Some((token, _max_age)) = auth::create_session(&state.db, &user_id, ua) else {
        return Err(AppError::internal("could not create session"));
    };
    let dest = if let Some(n) = auth::sanitize_next(Some(&next)) {
        n
    } else {
        let user = auth::user_from_session(&state.db, &token);
        user.as_ref()
            .and_then(|u| default_workspace_slug(&state.db, u))
            .map(|s| format!("/{s}/links"))
            .unwrap_or_else(|| "/".into())
    };
    let mut resp = redirect_response(&dest, Some(("success", "Welcome back!")), Some(&headers));
    add_session_cookie(&mut resp, &headers, &token);
    Ok(resp)
}

pub fn add_session_cookie(resp: &mut Response, headers: &HeaderMap, token: &str) {
    let cookie = auth::build_cookie(
        headers,
        auth::SESSION_COOKIE,
        token,
        auth::SESSION_TTL_MS / 1000,
        true,
    );
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append("set-cookie", v);
    }
}

pub fn clear_session_cookie(resp: &mut Response, headers: &HeaderMap) {
    let cookie = auth::build_cookie(headers, auth::SESSION_COOKIE, "", 0, true);
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append("set-cookie", v);
    }
}

pub fn url_encode(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

pub async fn register_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(q): Query<QueryMap>,
) -> AppResult<Response> {
    if current_user(&state, &headers).is_some() {
        return Ok(redirect_response("/", None, None));
    }
    let next = q_get(&q, "next").unwrap_or_default();
    let has_users = users_exist(&state);
    let invite_ok = invite_allows_signup(&state, &next);
    let signups_closed = state.config.disable_signups && has_users && !invite_ok;
    let extra = json!({
        "user": null,
        "error": null,
        "next": next,
        "mode": "register",
        "name": "",
        "email": q_get(&q, "email").unwrap_or_default(),
        "workspace_name": "",
        "disable_signups": signups_closed,
        "needs_setup": !has_users,
        "invite_signup": invite_ok && state.config.disable_signups,
    });
    render_full(&state, &headers, "pages/register.html", extra)
}

pub async fn register_post(
    State(state): State<SharedState>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    form: FormData,
) -> AppResult<Response> {
    let ip = real_ip(&state, &headers, Some(addr));
    let name = form.str("name").trim().to_string();
    let email = form.str("email").trim().to_ascii_lowercase();
    let password = form.str("password");
    let workspace_name = {
        let w = form.str("workspace_name").trim().to_string();
        if w.is_empty() {
            format!("{}'s workspace", if name.is_empty() { "My".to_string() } else { name.split_whitespace().next().unwrap_or("My").to_string() })
        } else {
            w
        }
    };
    let next = form.str("next");

    // Signup policy:
    // - If public signups are disabled and at least one account exists, only
    //   registration bound to a pending workspace invite is allowed.
    // - On an empty database the first administrator can always be created,
    //   even when UNIGO_DISABLE_SIGNUPS=1 is set from the start.
    let has_users = users_exist(&state);
    let invite_ok = invite_allows_signup(&state, &next);
    let signups_closed = state.config.disable_signups && has_users && !invite_ok;

    let render_error = |state: &SharedState, headers: &HeaderMap, msg: &str| -> AppResult<Response> {
        render_full(
            state,
            headers,
            "pages/register.html",
            json!({
                "user": null,
                "error": msg,
                "next": next,
                "mode": "register",
                "name": name,
                "email": email,
                "workspace_name": workspace_name,
                "disable_signups": signups_closed,
                "needs_setup": !has_users,
                "invite_signup": invite_ok && state.config.disable_signups,
            }),
        )
    };

    if signups_closed {
        return render_error(&state, &headers, "Signups are disabled on this UniGo instance.");
    }
    if !crate::ratelimit::allow_register(&state.kv, &ip).await {
        return render_error(&state, &headers, "Too many sign-up attempts. Please try again later.");
    }
    if name.is_empty() || name.chars().count() > 80 {
        return render_error(&state, &headers, "Enter your name (up to 80 characters).");
    }
    if !valid_email(&email) {
        return render_error(&state, &headers, "Enter a valid email address.");
    }
    if password.len() < 8 {
        return render_error(&state, &headers, "Password must be at least 8 characters.");
    }
    if password.len() > 128 {
        return render_error(&state, &headers, "Password must be 128 characters or fewer.");
    }
    if workspace_name.chars().count() > 60 {
        return render_error(&state, &headers, "Workspace name must be 60 characters or fewer.");
    }

    let exists: bool = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM users WHERE email = ?1 COLLATE NOCASE",
                [&email],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n > 0)
        .unwrap_or(false);
    if exists {
        return render_error(&state, &headers, "An account with that email already exists. Try logging in.");
    }

    let Ok(password_hash) = auth::hash_password(&password) else {
        return render_error(&state, &headers, "Could not secure your password. Please try again.");
    };
    let user_id = new_id("usr");
    let now = now_ms();
    // When signups are closed (and this isn't an invite-bound registration),
    // make the "first user only" rule atomic so concurrent requests can't both
    // create an account on an empty instance.
    let first_user_only = if state.config.disable_signups && !invite_ok { 1i64 } else { 0i64 };
    let inserted = state.db.with(|c| {
        c.execute(
            "INSERT INTO users (id, name, email, password_hash, created_at)
             SELECT ?1, ?2, ?3, ?4, ?5
             WHERE ?6 = 0 OR NOT EXISTS (SELECT 1 FROM users)",
            crate::dbapi::params![user_id, name, email, password_hash, now, first_user_only],
        )
    });
    match inserted {
        Ok(0) => {
            return render_error(&state, &headers, "Signups are disabled on this UniGo instance.");
        }
        Err(e) => {
            return render_error(&state, &headers, &format!("Could not create your account: {e}"));
        }
        Ok(_) => {}
    }

    match super::workspaces::create_workspace(
        &state.db,
        &user_id,
        &workspace_name,
        &state.config.default_domain,
    ) {
        Ok(ws) => {
            let ua = headers
                .get(header::USER_AGENT)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let Some((token, _)) = auth::create_session(&state.db, &user_id, ua) else {
                return render_error(&state, &headers, "Account created, but sign in failed. Try logging in.");
            };
            let dest = if let Some(n) = auth::sanitize_next(Some(&next)) {
                n
            } else if ws.slug.is_empty() {
                "/".into()
            } else {
                format!("/{}/links", ws.slug)
            };
            let mut resp = redirect_response(
                &dest,
                Some(("success", "Welcome to UniGo! Your workspace is ready.")),
                Some(&headers),
            );
            add_session_cookie(&mut resp, &headers, &token);
            Ok(resp)
        }
        Err(e) => {
            // Roll back the user row so the email isn't stuck.
            let _ = state.db.with(|c| c.execute("DELETE FROM users WHERE id = ?1", [&user_id]));
            render_error(&state, &headers, &e)
        }
    }
}

pub async fn logout_post(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    if let Some(token) = auth::cookie_value(&headers, auth::SESSION_COOKIE) {
        auth::delete_session(&state.db, &token);
    }
    let mut resp = redirect_response("/", Some(("success", "You've been signed out.")), Some(&headers));
    clear_session_cookie(&mut resp, &headers);
    resp
}

// ───────────────────────────── invites ─────────────────────────────

pub async fn invite_accept(
    State(state): State<SharedState>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(code): Path<String>,
) -> AppResult<Response> {
    let ip = real_ip(&state, &headers, Some(addr));
    if !crate::ratelimit::allow_invite(&state.kv, &ip).await {
        return Ok(status_page(
            &state,
            &headers,
            StatusCode::TOO_MANY_REQUESTS,
            "Too many attempts",
            "Please wait a moment and try opening the invite link again.",
            429,
        ));
    }
    let invite: Option<(String, String, String, Option<i64>, Option<i64>)> = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT id, workspace_id, role, expires_at, accepted_at FROM workspace_invites WHERE code = ?1",
                [&code],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
        })
        .ok()
        .flatten();

    let Some((invite_id, workspace_id, role_str, expires_at, accepted_at)) = invite else {
        return Ok(status_page(
            &state,
            &headers,
            StatusCode::NOT_FOUND,
            "Invite not found",
            "This invite link is invalid or has been revoked.",
            404,
        ));
    };
    if accepted_at.is_some() {
        return Ok(status_page(
            &state,
            &headers,
            StatusCode::GONE,
            "Invite already used",
            "This invite link has already been accepted.",
            410,
        ));
    }
    if let Some(exp) = expires_at {
        if exp <= now_ms() {
            return Ok(status_page(
                &state,
                &headers,
                StatusCode::GONE,
                "Invite expired",
                "This invite link has expired. Ask a workspace admin for a new one.",
                410,
            ));
        }
    }
    let ws: Option<crate::models::Workspace> = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT id, name, slug, logo_url, primary_domain, created_at, updated_at FROM workspaces WHERE id = ?1",
                [&workspace_id],
                crate::models::Workspace::from_row,
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some(ws) = ws else {
        return Ok(status_page(&state, &headers, StatusCode::NOT_FOUND, "Workspace not found", "The workspace for this invite no longer exists.", 404));
    };

    let Some(user) = current_user(&state, &headers) else {
        let next = format!("/invites/{code}");
        return Ok(redirect_response(
            &format!("/login?next={}", url_encode(&next)),
            Some(("info", "Sign in or create an account to accept your invite.")),
            Some(&headers),
        ));
    };

    let already: bool = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
                crate::dbapi::params![ws.id, user.id],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n > 0)
        .unwrap_or(false);
    if !already {
        let role = crate::models::parse_role(&role_str);
        let result = state.db.tx(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO workspace_members (workspace_id, user_id, role, created_at) VALUES (?1, ?2, ?3, ?4)",
                crate::dbapi::params![ws.id, user.id, role.as_str(), now_ms()],
            )?;
            tx.execute(
                "UPDATE workspace_invites SET accepted_at = ?1, accepted_by = ?2 WHERE id = ?3",
                crate::dbapi::params![now_ms(), user.id, invite_id],
            )?;
            Ok(())
        });
        if let Err(e) = result {
            return Err(AppError::internal(format!("invite accept failed: {e}")));
        }
    }
    Ok(redirect_response(
        &format!("/{}/links", ws.slug),
        Some(("success", &format!("You've joined {}!", ws.name))),
        Some(&headers),
    ))
}

fn status_page(
    state: &SharedState,
    headers: &HeaderMap,
    status: StatusCode,
    heading: &str,
    message: &str,
    code: u16,
) -> Response {
    let extra = json!({
        "user": null,
        "app_url": main_app_url(state, headers),
        "icon": "alert",
        "heading": heading,
        "message": message,
        "code": code.to_string(),
    });
    match render_full(state, headers, "status.html", extra) {
        Ok(mut resp) => {
            *resp.status_mut() = status;
            resp
        }
        Err(e) => e.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::invite_code_from_next;

    #[test]
    fn invite_next_paths_are_parsed_safely() {
        assert_eq!(
            invite_code_from_next("/invites/AbCdEf1234567890Xyz_-").as_deref(),
            Some("AbCdEf1234567890Xyz_-")
        );
        assert_eq!(
            invite_code_from_next("/invites/AbCdEf1234567890?x=1#frag").as_deref(),
            Some("AbCdEf1234567890")
        );
        assert_eq!(invite_code_from_next("/invites/short"), None);
        assert_eq!(invite_code_from_next("/invites/"), None);
        assert_eq!(invite_code_from_next("/invites/bad code with spaces"), None);
        assert_eq!(
            invite_code_from_next("https://evil.example/invites/AbCdEf1234567890"),
            None
        );
        assert_eq!(invite_code_from_next("/login"), None);
        assert_eq!(invite_code_from_next(""), None);
    }
}
