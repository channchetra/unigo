//! Core domain models shared by handlers, templates and the REST API.
use crate::dbapi::Row;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub name: String,
    pub email: String,
    pub avatar_url: Option<String>,
    pub default_workspace_id: Option<String>,
    pub created_at: i64,
}

impl User {
    pub fn from_row(row: &Row) -> crate::dbapi::Result<Self> {
        Ok(User {
            id: row.get("id")?,
            name: row.get("name")?,
            email: row.get("email")?,
            avatar_url: row.get("avatar_url")?,
            default_workspace_id: row.get("default_workspace_id")?,
            created_at: row.get("created_at")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub logo_url: Option<String>,
    pub primary_domain: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Workspace {
    pub fn from_row(row: &Row) -> crate::dbapi::Result<Self> {
        Ok(Workspace {
            id: row.get("id")?,
            name: row.get("name")?,
            slug: row.get("slug")?,
            logo_url: row.get("logo_url")?,
            primary_domain: row.get("primary_domain")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Admin,
    Member,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Admin => "admin",
            Role::Member => "member",
        }
    }
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "owner" => Some(Role::Owner),
            "admin" => Some(Role::Admin),
            "member" => Some(Role::Member),
            _ => None,
        }
    }
    /// Owners and admins can manage workspace settings, members, domains, etc.
    pub fn can_manage(&self) -> bool {
        matches!(self, Role::Owner | Role::Admin)
    }
    pub fn is_owner(&self) -> bool {
        matches!(self, Role::Owner)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub logo_url: Option<String>,
    pub role: Role,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub color: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// Present in list contexts.
    #[serde(default)]
    pub link_count: i64,
}

impl Tag {
    pub fn from_row(row: &Row) -> crate::dbapi::Result<Self> {
        Ok(Tag {
            id: row.get("id")?,
            workspace_id: row.get("workspace_id")?,
            name: row.get("name")?,
            color: row.get("color")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            link_count: row.get::<_, Option<i64>>("link_count")?.unwrap_or(0),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub description: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub link_count: i64,
}

impl Folder {
    pub fn from_row(row: &Row) -> crate::dbapi::Result<Self> {
        Ok(Folder {
            id: row.get("id")?,
            workspace_id: row.get("workspace_id")?,
            name: row.get("name")?,
            description: row.get("description")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            link_count: row.get::<_, Option<i64>>("link_count")?.unwrap_or(0),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Domain {
    pub id: String,
    pub workspace_id: String,
    pub slug: String,
    pub verified: bool,
    pub verification_token: String,
    pub not_found_url: Option<String>,
    pub expired_url: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub link_count: i64,
}

impl Domain {
    pub fn from_row(row: &Row) -> crate::dbapi::Result<Self> {
        Ok(Domain {
            id: row.get("id")?,
            workspace_id: row.get("workspace_id")?,
            slug: row.get("slug")?,
            verified: row.get::<_, i64>("verified")? != 0,
            verification_token: row.get("verification_token")?,
            not_found_url: row.get("not_found_url")?,
            expired_url: row.get("expired_url")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            link_count: row.get::<_, Option<i64>>("link_count")?.unwrap_or(0),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UtmTemplate {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub utm_source: Option<String>,
    pub utm_medium: Option<String>,
    pub utm_campaign: Option<String>,
    pub utm_term: Option<String>,
    pub utm_content: Option<String>,
    pub ref_param: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl UtmTemplate {
    pub fn from_row(row: &Row) -> crate::dbapi::Result<Self> {
        Ok(UtmTemplate {
            id: row.get("id")?,
            workspace_id: row.get("workspace_id")?,
            name: row.get("name")?,
            utm_source: row.get("utm_source")?,
            utm_medium: row.get("utm_medium")?,
            utm_campaign: row.get("utm_campaign")?,
            utm_term: row.get("utm_term")?,
            utm_content: row.get("utm_content")?,
            ref_param: row.get("ref_param")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

/// Default splash screen colors used when a workspace has no explicit values.
pub const SPLASH_DEFAULT_TITLE: &str = "Please wait while we redirect you";
pub const SPLASH_DEFAULT_SUBTITLE: &str = "You are leaving this short link and will be redirected to your destination in a few seconds.";
pub const SPLASH_DEFAULT_BUTTON: &str = "Continue now";
pub const SPLASH_DEFAULT_BG: &str = "#0b3a53";
pub const SPLASH_DEFAULT_ACCENT: &str = "#f5c518";

/// Per-workspace splash screen (interstitial) configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSplash {
    pub enabled: bool,
    pub title: String,
    pub subtitle: String,
    pub button_text: String,
    pub countdown: i64,
    pub bg_color: String,
    pub accent_color: String,
    pub logo_url: Option<String>,
    pub right_logo_url: Option<String>,
    pub bg_image_url: Option<String>,
    pub workspace_name: String,
    pub workspace_logo_url: Option<String>,
}

impl Default for WorkspaceSplash {
    fn default() -> Self {
        WorkspaceSplash {
            enabled: false,
            title: SPLASH_DEFAULT_TITLE.into(),
            subtitle: SPLASH_DEFAULT_SUBTITLE.into(),
            button_text: SPLASH_DEFAULT_BUTTON.into(),
            countdown: 4,
            bg_color: SPLASH_DEFAULT_BG.into(),
            accent_color: SPLASH_DEFAULT_ACCENT.into(),
            logo_url: None,
            right_logo_url: None,
            bg_image_url: None,
            workspace_name: "UniGo".into(),
            workspace_logo_url: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Link {
    pub id: String,
    pub workspace_id: String,
    pub domain: String,
    pub key: String,
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    pub video: Option<String>,
    pub proxy: bool,
    pub rewrite: bool,
    pub archived: bool,
    pub expires_at: Option<i64>,
    pub expired_url: Option<String>,
    pub password_hash: Option<String>,
    pub max_clicks: Option<i64>,
    pub clicks: i64,
    pub leads: i64,
    pub sales: i64,
    pub sale_amount: i64,
    pub last_clicked_at: Option<i64>,
    pub track_conversion: bool,
    pub do_index: bool,
    pub ios: Option<String>,
    pub android: Option<String>,
    /// JSON object mapping country code -> destination URL.
    pub geo: Option<String>,
    pub utm_source: Option<String>,
    pub utm_medium: Option<String>,
    pub utm_campaign: Option<String>,
    pub utm_term: Option<String>,
    pub utm_content: Option<String>,
    pub ref_param: Option<String>,
    pub comments: Option<String>,
    pub folder_id: Option<String>,
    /// Splash screen override: `None` follows the workspace setting,
    /// `Some(true)` forces the splash screen, `Some(false)` disables it.
    pub splash_override: Option<bool>,
    pub created_by: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub const LINK_COLUMNS: &str = "id, workspace_id, domain, key, url, title, description, image, video, proxy, rewrite, archived, expires_at, expired_url, password_hash, max_clicks, clicks, leads, sales, sale_amount, last_clicked_at, track_conversion, do_index, ios, android, geo, utm_source, utm_medium, utm_campaign, utm_term, utm_content, ref_param, comments, folder_id, splash_override, created_by, created_at, updated_at";

impl Link {
    pub fn from_row(row: &Row) -> crate::dbapi::Result<Self> {
        Ok(Link {
            id: row.get("id")?,
            workspace_id: row.get("workspace_id")?,
            domain: row.get("domain")?,
            key: row.get("key")?,
            url: row.get("url")?,
            title: row.get("title")?,
            description: row.get("description")?,
            image: row.get("image")?,
            video: row.get("video")?,
            proxy: row.get::<_, i64>("proxy")? != 0,
            rewrite: row.get::<_, i64>("rewrite")? != 0,
            archived: row.get::<_, i64>("archived")? != 0,
            expires_at: row.get("expires_at")?,
            expired_url: row.get("expired_url")?,
            password_hash: row.get("password_hash")?,
            max_clicks: row.get("max_clicks")?,
            clicks: row.get("clicks")?,
            leads: row.get("leads")?,
            sales: row.get("sales")?,
            sale_amount: row.get("sale_amount")?,
            last_clicked_at: row.get("last_clicked_at")?,
            track_conversion: row.get::<_, i64>("track_conversion")? != 0,
            do_index: row.get::<_, i64>("do_index")? != 0,
            ios: row.get("ios")?,
            android: row.get("android")?,
            geo: row.get("geo")?,
            utm_source: row.get("utm_source")?,
            utm_medium: row.get("utm_medium")?,
            utm_campaign: row.get("utm_campaign")?,
            utm_term: row.get("utm_term")?,
            utm_content: row.get("utm_content")?,
            ref_param: row.get("ref_param")?,
            comments: row.get("comments")?,
            folder_id: row.get("folder_id")?,
            splash_override: row
                .get::<_, Option<i64>>("splash_override")?
                .map(|v| v != 0),
            created_by: row.get("created_by")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }

    pub fn is_expired(&self, now: i64) -> bool {
        matches!(self.expires_at, Some(t) if t <= now)
    }

    pub fn is_maxed(&self) -> bool {
        matches!(self.max_clicks, Some(m) if self.clicks >= m)
    }
}

/// A link joined with its tags, folder name and a 14-day sparkline for list views.
#[derive(Debug, Clone, Serialize)]
pub struct LinkWithMeta {
    #[serde(flatten)]
    pub link: Link,
    pub tags: Vec<Tag>,
    pub folder_name: Option<String>,
    /// 14 normalized (0-100) daily sparkline values, oldest first.
    pub spark: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClickEvent {
    pub click_id: String,
    pub workspace_id: String,
    pub link_id: String,
    pub domain: String,
    pub key: String,
    pub url: String,
    pub timestamp: i64,
    pub identity_hash: String,
    pub ip: String,
    pub ip_hash: String,
    pub country: String,
    pub region: String,
    pub city: String,
    pub continent: String,
    pub latitude: String,
    pub longitude: String,
    pub device: String,
    pub device_vendor: String,
    pub device_model: String,
    pub browser: String,
    pub browser_version: String,
    pub os: String,
    pub os_version: String,
    pub referer: String,
    pub referer_url: String,
    pub ua: String,
    pub bot: bool,
    pub qr: bool,
    pub trigger: String,
}

/// A click row joined with link details, for the Events table.
#[derive(Debug, Clone, Serialize)]
pub struct ClickRow {
    pub id: i64,
    pub click_id: String,
    pub link_id: String,
    pub domain: String,
    pub key: String,
    pub link_title: Option<String>,
    pub url: String,
    pub timestamp: i64,
    pub country: String,
    pub city: String,
    pub region: String,
    pub device: String,
    pub browser: String,
    pub os: String,
    pub referer: String,
    pub referer_url: String,
    pub trigger: String,
    pub qr: bool,
    pub identity_hash: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Conversion {
    pub id: String,
    pub workspace_id: String,
    pub link_id: Option<String>,
    pub click_id: Option<String>,
    pub event: String,
    pub customer_name: Option<String>,
    pub customer_email: Option<String>,
    pub customer_id: Option<String>,
    pub amount: i64,
    pub currency: String,
    pub country: Option<String>,
    pub created_at: i64,
    // joined fields
    pub link_domain: Option<String>,
    pub link_key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Token {
    pub id: String,
    pub workspace_id: String,
    pub user_id: Option<String>,
    pub name: String,
    pub partial_key: String,
    pub scopes: String,
    #[serde(default)]
    pub scopes_list: Vec<String>,
    pub expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Webhook {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub url: String,
    pub secret: String,
    pub triggers: Vec<String>,
    pub disabled_at: Option<i64>,
    pub consecutive_failures: i64,
    pub last_failed_at: Option<i64>,
    pub last_status: Option<i64>,
    pub last_delivery_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub delivery_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WebhookDelivery {
    pub id: String,
    pub webhook_id: String,
    pub event: String,
    pub url: String,
    pub status_code: Option<i64>,
    pub success: bool,
    pub error: Option<String>,
    pub duration_ms: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Member {
    pub user_id: String,
    pub name: String,
    pub email: String,
    pub avatar_url: Option<String>,
    pub role: Role,
    pub created_at: i64,
    /// Name of the group this membership is granted through, if any.
    pub via_group: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupMember {
    pub user_id: String,
    pub name: String,
    pub email: String,
    pub avatar_url: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupWorkspace {
    pub workspace_id: String,
    pub name: String,
    pub slug: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UserGroup {
    pub id: String,
    pub owner_user_id: String,
    pub name: String,
    pub description: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub member_count: i64,
    pub workspace_count: i64,
    pub members: Vec<GroupMember>,
    pub workspaces: Vec<GroupWorkspace>,
}

/// A group granted access to a workspace (for the Members page).
#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceGroupGrant {
    pub group_id: String,
    pub name: String,
    pub description: Option<String>,
    pub role: String,
    pub member_count: i64,
    pub owner_name: String,
    pub owned_by_me: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Invite {
    pub id: String,
    pub workspace_id: String,
    pub code: String,
    pub email: Option<String>,
    pub role: Role,
    pub created_at: i64,
    pub expires_at: Option<i64>,
}

pub fn parse_role(s: &str) -> Role {
    Role::parse(s).unwrap_or(Role::Member)
}

