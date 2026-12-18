//! Layered fixed-window rate limiting backed by Valkey (or the in-process fallback).
use crate::kv::Kv;

#[derive(Debug, Clone, Copy)]
pub struct Tier {
    pub limit: i64,
    pub window: u64,
    pub prefix: &'static str,
}

const LOGIN_TIERS: &[Tier] = &[
    Tier { limit: 10, window: 60, prefix: "rl:login:m" },
    Tier { limit: 30, window: 3600, prefix: "rl:login:h" },
    Tier { limit: 120, window: 86400, prefix: "rl:login:d" },
];

const REGISTER_TIERS: &[Tier] = &[
    Tier { limit: 5, window: 60, prefix: "rl:register:m" },
    Tier { limit: 20, window: 3600, prefix: "rl:register:h" },
    Tier { limit: 60, window: 86400, prefix: "rl:register:d" },
];

const UNLOCK_TIERS: &[Tier] = &[
    Tier { limit: 10, window: 60, prefix: "rl:unlock:m" },
    Tier { limit: 30, window: 3600, prefix: "rl:unlock:h" },
    Tier { limit: 100, window: 86400, prefix: "rl:unlock:d" },
];

const INVITE_TIERS: &[Tier] = &[
    Tier { limit: 20, window: 60, prefix: "rl:invite:m" },
    Tier { limit: 100, window: 3600, prefix: "rl:invite:h" },
];

async fn allow_all(kv: &Kv, tiers: &[Tier], id: &str) -> bool {
    for t in tiers {
        let key = format!("{}:{}", t.prefix, id);
        let count = kv.incr_with_ttl(&key, t.window).await;
        if count > t.limit {
            return false;
        }
    }
    true
}

pub async fn allow_login(kv: &Kv, ip: &str) -> bool {
    allow_all(kv, LOGIN_TIERS, ip).await
}

pub async fn allow_register(kv: &Kv, ip: &str) -> bool {
    allow_all(kv, REGISTER_TIERS, ip).await
}

pub async fn allow_unlock(kv: &Kv, ip: &str, link_id: &str) -> bool {
    allow_all(kv, UNLOCK_TIERS, &format!("{ip}:{link_id}")).await
}

pub async fn allow_invite(kv: &Kv, ip: &str) -> bool {
    allow_all(kv, INVITE_TIERS, ip).await
}
