//! HTTP layer: application state, router and shared handlers.
pub mod account;
pub mod analytics;
pub mod api;
pub mod common;
pub mod domains;
pub mod groups;
pub mod links;
pub mod members;
pub mod public;
pub mod redirect;
pub mod settings;
pub mod taxonomy;
pub mod workspaces;

use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use minijinja::Environment;
use std::sync::Arc;
use tower_http::compression::CompressionLayer;

use crate::config::Config;
use crate::db::Db;
use crate::geoip::GeoIpBlocks;
use crate::kv::Kv;
use crate::templates::Assets;

pub struct AppState {
    pub config: Config,
    pub db: Db,
    pub kv: Arc<Kv>,
    pub env: Environment<'static>,
    pub http: reqwest::Client,
    pub geoip: parking_lot::RwLock<Option<GeoIpBlocks>>,
    pub resolver: hickory_resolver::TokioResolver,
    pub started_at: i64,
}

pub type SharedState = Arc<AppState>;

pub fn router(state: SharedState) -> Router {
    Router::new()
        // ── public & auth ──
        .route("/", get(public::landing))
        .route("/login", get(public::login_page).post(public::login_post))
        .route("/register", get(public::register_page).post(public::register_post))
        .route("/logout", post(public::logout_post))
        .route("/invites/{code}", get(public::invite_accept))
        .route("/workspaces/new", get(workspaces::new_modal))
        .route("/workspaces", post(workspaces::create))
        .route("/account/settings", get(account::account_page).post(account::account_update))
        .route("/account/settings/password", post(account::password_update))
        .route("/account/groups", get(groups::account_groups_page).post(groups::group_create))
        .route("/account/groups/new", get(groups::group_modal))
        .route("/account/groups/edit", get(groups::group_modal))
        .route("/account/groups/{id}", post(groups::group_update))
        .route("/account/groups/{id}/delete", post(groups::group_delete))
        .route("/account/groups/{id}/members", post(groups::group_add_member))
        .route("/account/groups/{id}/members/{user_id}/remove", post(groups::group_remove_member))
        // ── links ──
        .route("/{ws}/links", get(links::index).post(links::create))
        .route("/{ws}/links/random-key", get(links::random_key_api))
        .route("/{ws}/links/new", get(links::new_modal))
        .route("/{ws}/links/edit", get(links::edit_modal))
        .route("/{ws}/links/export", get(links::export_csv))
        .route(
            "/{ws}/links/import",
            get(links::import_modal)
                .post(links::import)
                .layer(axum::extract::DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route("/{ws}/links/{id}", post(links::update))
        .route("/{ws}/links/{id}/archive", post(links::archive))
        .route("/{ws}/links/{id}/delete", post(links::destroy))
        .route("/{ws}/links/{id}/qr", get(links::qr_modal))
        .route("/{ws}/links/{domain}/{*key}", get(analytics::link_detail_route))
        // ── analytics / events / customers ──
        .route("/{ws}/analytics", get(analytics::analytics_page))
        .route("/{ws}/analytics/export", get(analytics::analytics_export))
        .route("/{ws}/events", get(analytics::events_page))
        .route("/{ws}/events/export", get(analytics::events_export))
        .route("/{ws}/customers", get(analytics::customers_page))
        // ── domains ──
        .route("/{ws}/domains", get(domains::domains_page).post(domains::domain_create))
        .route("/{ws}/domains/new", get(domains::domain_new_modal))
        .route("/{ws}/domains/default/primary", post(domains::domain_set_default_primary))
        .route("/{ws}/domains/{id}/verify", post(domains::domain_verify))
        .route("/{ws}/domains/{id}/primary", post(domains::domain_primary))
        .route("/{ws}/domains/{id}/edit", get(domains::domain_edit_modal))
        .route("/{ws}/domains/{id}/update", post(domains::domain_update))
        .route("/{ws}/domains/{id}/delete", post(domains::domain_delete))
        // ── tags ──
        .route("/{ws}/tags", get(taxonomy::tags_page).post(taxonomy::tag_create))
        .route("/{ws}/tags/new", get(taxonomy::tag_modal))
        .route("/{ws}/tags/edit", get(taxonomy::tag_modal))
        .route("/{ws}/tags/{id}", post(taxonomy::tag_update))
        .route("/{ws}/tags/{id}/delete", post(taxonomy::tag_delete))
        // ── folders ──
        .route("/{ws}/folders", get(taxonomy::folders_page).post(taxonomy::folder_create))
        .route("/{ws}/folders/new", get(taxonomy::folder_modal))
        .route("/{ws}/folders/edit", get(taxonomy::folder_modal))
        .route("/{ws}/folders/{id}", post(taxonomy::folder_update))
        .route("/{ws}/folders/{id}/delete", post(taxonomy::folder_delete))
        // ── UTM templates ──
        .route("/{ws}/utm", get(taxonomy::utm_page).post(taxonomy::utm_create))
        .route("/{ws}/utm/new", get(taxonomy::utm_modal))
        .route("/{ws}/utm/edit", get(taxonomy::utm_modal))
        .route("/{ws}/utm/{id}", post(taxonomy::utm_update))
        .route("/{ws}/utm/{id}/delete", post(taxonomy::utm_delete))
        // ── workspace settings ──
        .route("/{ws}/settings", get(settings::general_page).post(settings::general_update))
        .route("/{ws}/settings/splash", post(settings::splash_update))
        .route("/{ws}/settings/geoip/update", post(settings::geoip_update))
        .route("/{ws}/settings/backup/run", post(settings::backup_run))
        .route("/{ws}/settings/delete", post(settings::workspace_delete))
        .route("/{ws}/settings/members", get(members::members_page))
        .route("/{ws}/settings/members/invite", post(members::invite_create))
        .route("/{ws}/settings/members/{user_id}/role", post(members::member_role))
        .route("/{ws}/settings/members/{user_id}/remove", post(members::member_remove))
        .route("/{ws}/settings/invites/{id}/revoke", post(members::invite_revoke))
        .route("/{ws}/settings/groups", post(groups::workspace_group_grant))
        .route("/{ws}/settings/groups/{group_id}/revoke", post(groups::workspace_group_revoke))
        .route("/{ws}/settings/tokens", get(settings::tokens_page).post(settings::token_create))
        .route("/{ws}/settings/api", get(settings::api_reference_page))
        .route("/{ws}/settings/tokens/new", get(settings::token_new_modal))
        .route("/{ws}/settings/tokens/{id}/delete", post(settings::token_delete))
        .route("/{ws}/settings/webhooks", get(settings::webhooks_page).post(settings::webhook_create))
        .route("/{ws}/settings/webhooks/new", get(settings::webhook_modal))
        .route("/{ws}/settings/webhooks/edit", get(settings::webhook_modal))
        .route("/{ws}/settings/webhooks/{id}", post(settings::webhook_update))
        .route("/{ws}/settings/webhooks/{id}/delete", post(settings::webhook_delete))
        .route("/{ws}/settings/webhooks/{id}/test", post(settings::webhook_test))
        // ── JSON API ──
        .route("/api/metatags", get(api::metatags))
        .route("/api/qr/preview", get(api::qr_preview))
        .route("/api/qr/{link_id}", get(api::qr_image))
        .route(
            "/api/track/lead",
            get(api::track_lead_get).post(api::track_lead_post).options(api::track_options),
        )
        .route(
            "/api/track/sale",
            get(api::track_sale_get).post(api::track_sale_post).options(api::track_options),
        )
        .route("/api/v1/links", get(api::v1_list_links).post(api::v1_create_link))
        .route(
            "/api/v1/links/{id}",
            get(api::v1_get_link).patch(api::v1_update_link).delete(api::v1_delete_link),
        )
        .route("/api/v1/folders", get(api::v1_list_folders))
        .route("/api/v1/domains", get(api::v1_list_domains).post(api::v1_create_domain))
        .route("/api/v1/analytics", get(api::v1_analytics))
        // ── misc ──
        .route("/health", get(health))
        .route("/assets/{*path}", get(asset_handler))
        .route("/favicon.svg", get(favicon))
        .route("/favicon.ico", get(favicon))
        .route("/robots.txt", get(robots))
        .fallback(redirect::fallback)
        .layer(middleware::from_fn_with_state(state.clone(), redirect::host_middleware))
        .layer(CompressionLayer::new())
        .with_state(state)
}

async fn health(State(state): State<SharedState>) -> Response {
    let kv = state.kv.status();
    let db_ok = state.db.health();
    let status = if db_ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    let body = serde_json::json!({
        "status": if db_ok { "ok" } else { "degraded" },
        "service": "unigo",
        "version": env!("CARGO_PKG_VERSION"),
        "database": if db_ok { "ok" } else { "error" },
        "databaseEngine": "libsql",
        "databaseMode": state.db.mode(),
        "cache": { "backend": kv.backend, "configured": kv.configured, "connected": kv.connected },
        "uptimeSeconds": (crate::util::now_ms() - state.started_at) / 1000,
    });
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

async fn asset_handler(Path(path): Path<String>) -> Response {
    if path.contains("..") {
        return StatusCode::NOT_FOUND.into_response();
    }
    match Assets::get(&path) {
        Some(file) => {
            let mime = mime_guess::from_path(&path).first_or_octet_stream();
            let cache = if path.starts_with("fonts/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            (
                [
                    (
                        header::CONTENT_TYPE,
                        HeaderValue::from_str(mime.as_ref())
                            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
                    ),
                    (header::CACHE_CONTROL, HeaderValue::from_static(cache)),
                ],
                file.data.into_owned(),
            )
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn favicon() -> Response {
    match Assets::get("favicon.svg") {
        Some(file) => (
            [
                (header::CONTENT_TYPE, "image/svg+xml"),
                (header::CACHE_CONTROL, "public, max-age=86400"),
            ],
            file.data.into_owned(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn robots() -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "User-agent: *\nAllow: /$\nDisallow: /api/\n",
    )
        .into_response()
}
