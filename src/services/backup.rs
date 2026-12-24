//! Full-database backups to S3-compatible object storage (AWS S3, Cloudflare R2,
//! MinIO, Backblaze B2). Local and embedded-replica libSQL databases are
//! snapshotted with SQLite's `VACUUM INTO` for a consistent full copy, then
//! uploaded using AWS Signature Version 4.
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::path::Path;
use std::time::Duration;

use crate::config::Config;
use crate::util::{new_id, now_ms, random_token, sha256_hex};
use crate::web::SharedState;

#[derive(Debug, Clone)]
pub struct BackupInfo {
    pub key: String,
    pub size: u64,
    pub uploaded_at: i64,
}

pub fn is_configured(config: &Config) -> bool {
    config.s3_bucket.is_some() && config.s3_access_key.is_some() && config.s3_secret_key.is_some()
}

pub fn meta_set(db: &crate::db::Db, key: &str, value: &str) {
    let _ = db.with(|c| {
        c.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            crate::dbapi::params![key, value],
        )
    });
}

fn snapshot_db(state: &SharedState, dest: &Path) -> Result<(), String> {
    if state.db.mode() == "remote" {
        return Err(
            "S3 backups require local or embedded-replica libSQL mode; remote sqld databases must be backed up on the sqld host."
                .into(),
        );
    }
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not create backup directory: {e}"))?;
    }
    let path_literal = dest.to_string_lossy().replace('\'', "''");
    let sql = format!("VACUUM INTO '{path_literal}'");
    state
        .db
        .with(|c| c.execute(&sql, ()))
        .map_err(|e| format!("database snapshot failed: {e}"))?;
    if !dest.exists() {
        return Err("database snapshot did not produce a file".into());
    }
    Ok(())
}

fn hmac_raw(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(data);
    let bytes = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    out
}

fn uri_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn encode_key_path(key: &str) -> String {
    key.split('/')
        .filter(|s| !s.is_empty())
        .map(uri_encode)
        .collect::<Vec<_>>()
        .join("/")
}

fn build_s3_url(config: &Config, key: &str) -> Result<(url::Url, String), String> {
    let bucket = config
        .s3_bucket
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or("UNIGO_S3_BUCKET is not configured")?;
    let region = &config.s3_region;
    let endpoint = config
        .s3_endpoint
        .clone()
        .unwrap_or_else(|| {
            if region == "us-east-1" {
                "https://s3.amazonaws.com".into()
            } else {
                format!("https://s3.{region}.amazonaws.com")
            }
        });
    let endpoint_url =
        url::Url::parse(&endpoint).map_err(|e| format!("invalid S3 endpoint URL: {e}"))?;
    let host = endpoint_url
        .host_str()
        .ok_or("S3 endpoint is missing a host")?
        .to_string();
    let scheme = endpoint_url.scheme();
    let port = endpoint_url
        .port()
        .map(|p| format!(":{p}"))
        .unwrap_or_default();
    let base_path = endpoint_url.path().trim_end_matches('/');
    let encoded_key = encode_key_path(key);
    let (host_header, url_str) = if config.s3_path_style {
        let host_header = format!("{host}{port}");
        let url_str = format!(
            "{scheme}://{host_header}{base_path}/{}/{encoded_key}",
            uri_encode(bucket)
        );
        (host_header, url_str)
    } else {
        let host_header = format!("{bucket}.{host}{port}");
        let url_str = format!("{scheme}://{host_header}{base_path}/{encoded_key}");
        (host_header, url_str)
    };
    let parsed = url::Url::parse(&url_str).map_err(|e| format!("invalid S3 URL: {e}"))?;
    Ok((parsed, host_header))
}

async fn upload_bytes(state: &SharedState, key: &str, bytes: &[u8]) -> Result<(), String> {
    let config = &state.config;
    let access_key = config
        .s3_access_key
        .as_deref()
        .ok_or("UNIGO_S3_ACCESS_KEY_ID is not configured")?;
    let secret_key = config
        .s3_secret_key
        .as_deref()
        .ok_or("UNIGO_S3_SECRET_ACCESS_KEY is not configured")?;
    let (url, host_header) = build_s3_url(config, key)?;
    let payload_hash = sha256_hex(bytes);
    let now = chrono::Utc::now();
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();

    let mut canonical_headers = vec![
        ("host".to_string(), host_header),
        ("x-amz-content-sha256".to_string(), payload_hash.clone()),
        ("x-amz-date".to_string(), amz_date.clone()),
    ];
    if let Some(token) = config.s3_session_token.as_deref() {
        canonical_headers.push(("x-amz-security-token".to_string(), token.to_string()));
    }
    canonical_headers.sort_by(|a, b| a.0.cmp(&b.0));
    let signed_headers = canonical_headers
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical_headers_str: String = canonical_headers
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect();
    let canonical_uri = url.path();
    let canonical_request = format!(
        "PUT\n{canonical_uri}\n\n{canonical_headers_str}\n{signed_headers}\n{payload_hash}"
    );
    let scope = format!("{date_stamp}/{}/s3/aws4_request", config.s3_region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );
    let k_date = hmac_raw(format!("AWS4{secret_key}").as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_raw(&k_date, config.s3_region.as_bytes());
    let k_service = hmac_raw(&k_region, b"s3");
    let k_signing = hmac_raw(&k_service, b"aws4_request");
    let signature = hex::encode(hmac_raw(&k_signing, string_to_sign.as_bytes()));
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    let mut req = state
        .http
        .put(url)
        .timeout(Duration::from_secs(120))
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .header("x-amz-content-sha256", &payload_hash)
        .header("x-amz-date", &amz_date)
        .header(reqwest::header::AUTHORIZATION, authorization);
    if let Some(token) = config.s3_session_token.as_deref() {
        req = req.header("x-amz-security-token", token);
    }
    let resp = req
        .body(bytes.to_vec())
        .send()
        .await
        .map_err(|e| format!("S3 upload failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(300).collect();
        return Err(format!("S3 upload returned HTTP {}: {}", status.as_u16(), snippet));
    }
    Ok(())
}

async fn run_backup_inner(state: &SharedState) -> Result<BackupInfo, String> {
    if !is_configured(&state.config) {
        return Err("S3 backups are not configured (set UNIGO_S3_BUCKET, UNIGO_S3_ACCESS_KEY_ID and UNIGO_S3_SECRET_ACCESS_KEY).".into());
    }
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let filename = format!("unigo-{stamp}-{}.db", &random_token(4).to_ascii_lowercase());
    let prefix = state.config.s3_prefix.trim_matches('/');
    let key = if prefix.is_empty() {
        filename.clone()
    } else {
        format!("{prefix}/{filename}")
    };
    let temp_path = state
        .config
        .data_dir
        .join(format!(".unigo-backup-{}-{}.db", new_id("tmp"), random_token(3)));
    let snap = snapshot_db(state, &temp_path);
    if let Err(e) = snap {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }
    let bytes = match std::fs::read(&temp_path) {
        Ok(b) => b,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!("could not read database snapshot: {e}"));
        }
    };
    let _ = std::fs::remove_file(&temp_path);
    let size = bytes.len() as u64;
    if let Err(e) = upload_bytes(state, &key, &bytes).await {
        return Err(e);
    }
    Ok(BackupInfo {
        key,
        size,
        uploaded_at: now_ms(),
    })
}

/// Run a full database snapshot and upload it to S3, recording status in `meta`.
pub async fn run_backup(state: &SharedState) -> Result<BackupInfo, String> {
    meta_set(&state.db, "backup_last_attempt_at", &now_ms().to_string());
    match run_backup_inner(state).await {
        Ok(info) => {
            meta_set(&state.db, "backup_last_at", &info.uploaded_at.to_string());
            meta_set(&state.db, "backup_last_key", &info.key);
            meta_set(&state.db, "backup_last_size", &info.size.to_string());
            meta_set(&state.db, "backup_last_error", "");
            Ok(info)
        }
        Err(e) => {
            meta_set(&state.db, "backup_last_error", &e);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s3_path_encoding_and_hashing_are_stable() {
        assert_eq!(uri_encode("a b/c~d"), "a%20b%2Fc~d");
        assert_eq!(
            encode_key_path("unigo-backups/unigo-20261224-010101-abcd.db"),
            "unigo-backups/unigo-20261224-010101-abcd.db"
        );
        let bytes = b"hello";
        assert_eq!(
            sha256_hex(bytes),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }
}
