//! Workspace plans and local usage limits. UniGo is self-hosted: plans are
//! local guardrails, and switching plans requires no payment provider.
use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Limits {
    pub links: i64,
    pub domains: i64,
    pub tags: i64,
    pub folders: i64,
    pub utm_templates: i64,
    pub members: i64,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct PlanDef {
    pub id: &'static str,
    pub name: &'static str,
    pub price: &'static str,
    pub period: &'static str,
    pub tagline: &'static str,
    pub limits: Limits,
    pub features: &'static [&'static str],
    pub highlighted: bool,
}

const FREE_FEATURES: &[&str] = &[
    "25 short links",
    "1 custom domain",
    "Basic click analytics",
    "QR codes & UTM builder",
    "Password, expiry & click limits",
    "Community support",
];

const PRO_FEATURES: &[&str] = &[
    "1,000 short links",
    "10 custom domains",
    "Geo & device targeting",
    "Conversion tracking",
    "REST API & webhooks",
    "10 team members",
];

const ENTERPRISE_FEATURES: &[&str] = &[
    "Unlimited short links",
    "Unlimited custom domains",
    "Unlimited team members",
    "Priority support & SLA",
    "Audit-ready data ownership",
    "Self-hosted, zero lock-in",
];

pub const PLANS: &[PlanDef] = &[
    PlanDef {
        id: "free",
        name: "Free",
        price: "$0",
        period: "forever",
        tagline: "Everything you need to get started with short links.",
        limits: Limits {
            links: 25,
            domains: 1,
            tags: 5,
            folders: 3,
            utm_templates: 5,
            members: 2,
        },
        features: FREE_FEATURES,
        highlighted: false,
    },
    PlanDef {
        id: "pro",
        name: "Pro",
        price: "$0",
        period: "self-hosted",
        tagline: "Full link attribution for growing teams on your own infrastructure.",
        limits: Limits {
            links: 1000,
            domains: 10,
            tags: 50,
            folders: 25,
            utm_templates: 50,
            members: 10,
        },
        features: PRO_FEATURES,
        highlighted: true,
    },
    PlanDef {
        id: "enterprise",
        name: "Enterprise",
        price: "Custom",
        period: "self-hosted",
        tagline: "Unlimited scale with dedicated support for large organizations.",
        limits: Limits {
            links: 10_000_000,
            domains: 10_000,
            tags: 100_000,
            folders: 100_000,
            utm_templates: 100_000,
            members: 100_000,
        },
        features: ENTERPRISE_FEATURES,
        highlighted: false,
    },
];

pub fn plan_def(id: &str) -> &'static PlanDef {
    PLANS
        .iter()
        .find(|p| p.id == id)
        .unwrap_or(&PLANS[1])
}

pub fn plan_limits(id: &str) -> Limits {
    plan_def(id).limits
}

pub fn plan_name(id: &str) -> &'static str {
    plan_def(id).name
}
