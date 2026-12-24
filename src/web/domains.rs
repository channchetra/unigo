//! Custom domains: add, verify via DNS, set primary, configure error redirects.
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

use crate::models::Domain;
use crate::services::dns::{verify_domain_txt, VerifyOutcome};
use crate::util::*;

use super::common::*;
use super::SharedState;

pub fn workspace_domains_full(state: &SharedState, ws_id: &str) -> Vec<Domain> {
    state
        .db
        .with(|c| {
            let mut stmt = c.prepare(
                "SELECT d.*, (SELECT COUNT(*) FROM links l WHERE l.domain = d.slug) AS link_count
                 FROM domains d WHERE d.workspace_id = ?1 ORDER BY d.created_at ASC",
            )?;
            let rows = stmt.query_map([ws_id], Domain::from_row)?;
            rows.collect()
        })
        .unwrap_or_default()
}

fn find_domain(state: &SharedState, ws_id: &str, id: &str) -> Option<Domain> {
    workspace_domains_full(state, ws_id).into_iter().find(|d| d.id == id)
}

pub fn valid_domain_name(raw: &str) -> Result<String, String> {
    let s = raw.trim().to_ascii_lowercase();
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(&s)
        .trim_end_matches('/')
        .to_string();
    if s.is_empty() || s.len() > 253 {
        return Err("Enter a domain name like go.example.com.".into());
    }
    if s.contains('/') || s.contains(':') || s.contains(' ') {
        return Err("Enter just the domain name, without a path, port or scheme.".into());
    }
    if !s.contains('.') {
        return Err("Enter a full domain name (for example go.example.com).".into());
    }
    for label in s.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err("That doesn't look like a valid domain name.".into());
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err("Domain labels can't start or end with a dash.".into());
        }
        if !label.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
            return Err("Domains can only contain letters, numbers, dots and dashes.".into());
        }
    }
    if s.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err("IP addresses aren't supported as custom domains.".into());
    }
    Ok(s)
}

pub async fn domains_page(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/domains"))?;
    let domains = workspace_domains_full(&state, &cx.ws.id);
    let extra = json!({
        "domains": domains,
        "active_nav": "domains",
        "is_manager": cx.role.can_manage(),
        "default_domain": state.config.default_domain,
        "cname_target": host_without_port(&state.config.default_domain),
        "is_primary_default": cx.ws.primary_domain == state.config.default_domain,
    });
    render_app(&state, &headers, &cx, "links", "Domains", "domains/index.html", extra)
}

pub async fn domain_new_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/domains"))?;
    require_manager(&cx)?;
    render_partial(
        &state,
        "modals/domain_new.html",
        json!({ "error": null, "slug": "", "ws": cx.ws }),
    )
}

pub async fn domain_create(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/domains"))?;
    require_manager(&cx)?;
    let raw = form.str("slug");
    let fail = |msg: &str| -> AppResult<Response> {
        render_partial(
            &state,
            "modals/domain_new.html",
            json!({ "error": msg, "slug": raw, "ws": cx.ws }),
        )
    };
    let domain_name = match valid_domain_name(&raw) {
        Ok(d) => d,
        Err(e) => return fail(&e),
    };
    if domain_name == state.config.default_domain
        || domain_name == host_without_port(&state.config.default_domain)
    {
        return fail("That's already the default domain.");
    }
    let taken: bool = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM domains WHERE slug = ?1 COLLATE NOCASE",
                [&domain_name],
                |r| r.get::<_, i64>(0),
            )
        })
        .map(|n| n > 0)
        .unwrap_or(false);
    if taken {
        return fail("That domain has already been added to a workspace.");
    }
    let id = new_id("dom");
    let token = random_token(12);
    let now = now_ms();
    let verified = state.config.auto_verify_domains;
    state.db.with(|c| {
        c.execute(
            "INSERT INTO domains (id, workspace_id, slug, verified, verification_token, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?6)",
            crate::dbapi::params![id, cx.ws.id, domain_name, verified as i64, token, now],
        )
    })?;
    let msg = if verified {
        "Domain added and marked active.".to_string()
    } else {
        format!("Domain added. Add the DNS records to verify {domain_name}.")
    };
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", &msg))
    } else {
        Ok(redirect_response(&format!("/{slug}/domains"), Some(("success", &msg)), Some(&headers)))
    }
}

pub async fn domain_verify(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/domains"))?;
    require_manager(&cx)?;
    let Some(domain) = find_domain(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That domain doesn't exist."));
    };
    let respond = |kind: &str, msg: &str| -> Response {
        if headers.contains_key("hx-request") {
            hx_refresh(&headers, kind, msg)
        } else {
            redirect_response(&format!("/{slug}/domains"), Some((kind, msg)), Some(&headers))
        }
    };
    if state.config.auto_verify_domains {
        state.db.with(|c| {
            c.execute(
                "UPDATE domains SET verified = 1, updated_at = ?1 WHERE id = ?2",
                crate::dbapi::params![now_ms(), id],
            )
        })?;
        return Ok(respond("success", &format!("{} is verified.", domain.slug)));
    }
    match verify_domain_txt(&state.resolver, &domain.slug, &domain.verification_token).await {
        VerifyOutcome::Verified => {
            state.db.with(|c| {
                c.execute(
                    "UPDATE domains SET verified = 1, updated_at = ?1 WHERE id = ?2",
                    crate::dbapi::params![now_ms(), id],
                )
            })?;
            Ok(respond("success", &format!("{} is verified!", domain.slug)))
        }
        VerifyOutcome::NotFound => Ok(respond(
            "error",
            &format!(
                "TXT record not found yet. Add a TXT record at _unigo.{} with the value unigo-verify={} and try again.",
                domain.slug, domain.verification_token
            ),
        )),
        VerifyOutcome::Error(e) => Ok(respond("error", &format!("DNS lookup failed: {e}"))),
    }
}

pub async fn domain_primary(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/domains"))?;
    require_manager(&cx)?;
    let Some(domain) = find_domain(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That domain doesn't exist."));
    };
    state.db.with(|c| {
        c.execute(
            "UPDATE workspaces SET primary_domain = ?1, updated_at = ?2 WHERE id = ?3",
            crate::dbapi::params![domain.slug, now_ms(), cx.ws.id],
        )
    })?;
    let msg = format!("{} is now your primary domain for new links.", domain.slug);
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", &msg))
    } else {
        Ok(redirect_response(&format!("/{slug}/domains"), Some(("success", &msg)), Some(&headers)))
    }
}

pub async fn domain_set_default_primary(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/domains"))?;
    require_manager(&cx)?;
    state.db.with(|c| {
        c.execute(
            "UPDATE workspaces SET primary_domain = ?1, updated_at = ?2 WHERE id = ?3",
            crate::dbapi::params![state.config.default_domain, now_ms(), cx.ws.id],
        )
    })?;
    let msg = "Default domain is now primary for new links.";
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", msg))
    } else {
        Ok(redirect_response(&format!("/{slug}/domains"), Some(("success", msg)), Some(&headers)))
    }
}

pub async fn domain_edit_modal(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/domains"))?;
    require_manager(&cx)?;
    let Some(domain) = find_domain(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That domain doesn't exist."));
    };
    let values = json!({
        "id": domain.id,
        "slug": domain.slug,
        "current_slug": domain.slug,
        "verified": domain.verified,
        "verification_token": domain.verification_token,
        "not_found_url": domain.not_found_url.clone().unwrap_or_default(),
        "expired_url": domain.expired_url.clone().unwrap_or_default(),
    });
    render_partial(
        &state,
        "modals/domain_edit.html",
        json!({
            "values": values,
            "error": null,
            "ws": cx.ws,
            "cname_target": host_without_port(&state.config.default_domain),
        }),
    )
}

pub async fn domain_update(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
    form: FormData,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/domains"))?;
    require_manager(&cx)?;
    let Some(domain) = find_domain(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That domain doesn't exist."));
    };
    let slug_raw = form
        .get("slug")
        .map(|s| s.to_string())
        .unwrap_or_else(|| domain.slug.clone());
    let not_found_raw = if form.get("not_found_url").is_some() {
        form.trimmed("not_found_url")
    } else {
        domain.not_found_url.clone()
    };
    let expired_raw = if form.get("expired_url").is_some() {
        form.trimmed("expired_url")
    } else {
        domain.expired_url.clone()
    };
    let mut errors: Vec<String> = Vec::new();
    let mut normalize_opt = |label: &str, raw: &Option<String>| -> Option<String> {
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
    };
    let not_found_url = normalize_opt("Not-found redirect URL", &not_found_raw);
    let expired_url = normalize_opt("Expired redirect URL", &expired_raw);
    let new_slug = match valid_domain_name(&slug_raw) {
        Ok(d) => d,
        Err(e) => {
            errors.push(e);
            domain.slug.clone()
        }
    };
    let slug_changed = new_slug != domain.slug;
    if slug_changed {
        if new_slug == state.config.default_domain
            || new_slug == host_without_port(&state.config.default_domain)
        {
            errors.push("That's already the default domain. Choose a different domain name.".into());
        } else {
            let taken: bool = state
                .db
                .with(|c| {
                    c.query_row(
                        "SELECT COUNT(*) FROM domains WHERE slug = ?1 COLLATE NOCASE AND id != ?2",
                        crate::dbapi::params![new_slug, domain.id],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .map(|n| n > 0)
                .unwrap_or(false);
            if taken {
                errors.push("That domain has already been added to a workspace.".into());
            }
        }
    }
    if !errors.is_empty() {
        let values = json!({
            "id": domain.id,
            "slug": slug_raw,
            "current_slug": domain.slug,
            "verified": domain.verified,
            "verification_token": domain.verification_token,
            "not_found_url": not_found_raw.unwrap_or_default(),
            "expired_url": expired_raw.unwrap_or_default(),
        });
        return render_partial(
            &state,
            "modals/domain_edit.html",
            json!({
                "values": values,
                "error": errors.join(" "),
                "ws": cx.ws,
                "cname_target": host_without_port(&state.config.default_domain),
            }),
        );
    }
    let message = if slug_changed {
        let keep_verified = state.config.auto_verify_domains;
        let new_token = if keep_verified {
            domain.verification_token.clone()
        } else {
            random_token(12)
        };
        let now = now_ms();
        state.db.tx(|tx| {
            tx.execute(
                "UPDATE links SET domain = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND domain = ?4",
                crate::dbapi::params![new_slug, now, cx.ws.id, domain.slug],
            )?;
            tx.execute(
                "UPDATE workspaces SET primary_domain = ?1, updated_at = ?2 WHERE id = ?3 AND primary_domain = ?4",
                crate::dbapi::params![new_slug, now, cx.ws.id, domain.slug],
            )?;
            tx.execute(
                "UPDATE domains SET slug = ?1, verified = ?2, verification_token = ?3, not_found_url = ?4, expired_url = ?5, updated_at = ?6 WHERE id = ?7",
                crate::dbapi::params![
                    new_slug,
                    keep_verified as i64,
                    new_token,
                    not_found_url,
                    expired_url,
                    now,
                    domain.id
                ],
            )?;
            Ok(())
        })?;
        if keep_verified {
            format!("Domain renamed to {new_slug}.")
        } else {
            format!("Domain renamed to {new_slug}. Add the DNS records to verify it.")
        }
    } else {
        state.db.with(|c| {
            c.execute(
                "UPDATE domains SET not_found_url = ?1, expired_url = ?2, updated_at = ?3 WHERE id = ?4",
                crate::dbapi::params![not_found_url, expired_url, now_ms(), id],
            )
        })?;
        "Domain settings saved.".to_string()
    };
    if headers.contains_key("hx-request") {
        Ok(hx_refresh(&headers, "success", &message))
    } else {
        Ok(redirect_response(&format!("/{slug}/domains"), Some(("success", &message)), Some(&headers)))
    }
}

pub async fn domain_delete(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, String)>,
) -> AppResult<Response> {
    let cx = require_ws(&state, &headers, &slug, &format!("/{slug}/domains"))?;
    require_manager(&cx)?;
    let Some(domain) = find_domain(&state, &cx.ws.id, &id) else {
        return Err(AppError::not_found("That domain doesn't exist."));
    };
    let link_count: i64 = state
        .db
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM links WHERE domain = ?1",
                [&domain.slug],
                |r| r.get(0),
            )
        })
        .unwrap_or(0);
    let respond = |kind: &str, msg: &str| -> Response {
        if headers.contains_key("hx-request") {
            hx_refresh(&headers, kind, msg)
        } else {
            redirect_response(&format!("/{slug}/domains"), Some((kind, msg)), Some(&headers))
        }
    };
    if link_count > 0 {
        return Ok(respond(
            "error",
            &format!(
                "{} still has {} link(s). Edit or delete them before removing the domain.",
                domain.slug, link_count
            ),
        ));
    }
    state
        .db
        .with(|c| c.execute("DELETE FROM domains WHERE id = ?1", [&id]))?;

    if cx.ws.primary_domain.eq_ignore_ascii_case(&domain.slug) {
        state.db.with(|c| {
            c.execute(
                "UPDATE workspaces SET primary_domain = ?1, updated_at = ?2 WHERE id = ?3",
                crate::dbapi::params![state.config.default_domain, now_ms(), cx.ws.id],
            )
        })?;
    }
    Ok(respond("success", &format!("{} removed.", domain.slug)))
}
