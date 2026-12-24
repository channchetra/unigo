//! Background maintenance: nightly ipverse GeoIP refresh and daily S3 database
//! backups, plus shared helpers used by the manual settings actions.
use std::time::Duration;

use crate::geoip::{self, BuildStats, GeoIpBlocks};
use crate::services::backup;
use crate::util::now_ms;
use crate::web::SharedState;

fn duration_until_next_utc(hour: u32, minute: u32) -> Duration {
    let now = chrono::Utc::now();
    let today = now
        .date_naive()
        .and_hms_opt(hour.min(23), minute.min(59), 0)
        .unwrap_or_else(|| now.naive_utc());
    let next = if today <= now.naive_utc() {
        today + chrono::Duration::days(1)
    } else {
        today
    };
    let millis = (next - now.naive_utc()).num_milliseconds().max(1000) as u64;
    Duration::from_millis(millis)
}

fn meta_set(state: &SharedState, key: &str, value: &str) {
    backup::meta_set(&state.db, key, value);
}

/// Download the latest ipverse dataset, compile it into the persistent data
/// directory, reload it in memory, and record status in `meta`.
pub async fn update_geoip(state: &SharedState) -> Result<BuildStats, String> {
    let target = geoip::runtime_dataset_path(&state.config.data_dir);
    let result = geoip::fetch_and_build_ipverse(
        &state.http,
        &state.config.geoip_update_url,
        &target,
    )
    .await;
    match result {
        Ok(stats) => {
            let loaded = GeoIpBlocks::load(&target)?;
            *state.geoip.write() = Some(loaded);
            let summary = stats_summary(&stats);
            meta_set(state, "geoip_updated_at", &now_ms().to_string());
            meta_set(state, "geoip_last_error", "");
            meta_set(state, "geoip_stats", &summary);
            tracing::info!("Updated ipverse GeoIP dataset at {} ({summary})", target.display());
            Ok(stats)
        }
        Err(e) => {
            meta_set(state, "geoip_last_error", &e);
            tracing::warn!("GeoIP update failed: {e}");
            Err(e)
        }
    }
}

pub fn stats_summary(stats: &BuildStats) -> String {
    format!(
        "{} countries · {} IPv4 + {} IPv6 prefixes ({} bytes)",
        stats.countries,
        stats.ipv4_prefixes,
        stats.ipv6_prefixes,
        stats.bytes
    )
}

/// Spawn nightly GeoIP refresh and daily S3 backup tasks.
pub fn spawn_schedulers(state: SharedState) {
    if state.config.geoip_auto_update {
        let st = state.clone();
        let hour = st.config.geoip_update_hour_utc.min(23);
        tokio::spawn(async move {
            loop {
                let wait = duration_until_next_utc(hour, 0);
                tokio::time::sleep(wait).await;
                if let Err(e) = update_geoip(&st).await {
                    tracing::warn!("Scheduled GeoIP update failed: {e}");
                }
            }
        });
        tracing::info!(
            "GeoIP auto-update enabled: daily at {:02}:00 UTC from {}",
            hour,
            state.config.geoip_update_url
        );
    } else {
        tracing::info!("GeoIP auto-update disabled (UNIGO_GEOIP_AUTO_UPDATE=0)");
    }

    if backup::is_configured(&state.config) {
        if state.config.backup_auto {
            let st = state.clone();
            let hour = st.config.backup_hour_utc.min(23);
            tokio::spawn(async move {
                loop {
                    let wait = duration_until_next_utc(hour, 0);
                    tokio::time::sleep(wait).await;
                    match backup::run_backup(&st).await {
                        Ok(info) => tracing::info!(
                            "Scheduled database backup uploaded to S3: {} ({} bytes)",
                            info.key,
                            info.size
                        ),
                        Err(e) => tracing::warn!("Scheduled S3 backup failed: {e}"),
                    }
                }
            });
            tracing::info!(
                "S3 database backups enabled: daily at {:02}:00 UTC (bucket: {})",
                hour,
                state.config.s3_bucket.as_deref().unwrap_or("")
            );
        } else {
            tracing::info!("S3 database backup configured; automatic schedule disabled");
        }
    } else {
        tracing::info!(
            "S3 database backups not configured (set UNIGO_S3_BUCKET, UNIGO_S3_ACCESS_KEY_ID, UNIGO_S3_SECRET_ACCESS_KEY)"
        );
    }
}
