//! DNS verification for custom domains: checks for a TXT record at
//! `_unigo.<domain>` containing `unigo-verify=<token>`.
use hickory_resolver::proto::rr::{RData, RecordType};
use hickory_resolver::TokioResolver;

pub enum VerifyOutcome {
    Verified,
    NotFound,
    Error(String),
}

pub async fn verify_domain_txt(resolver: &TokioResolver, domain: &str, token: &str) -> VerifyOutcome {
    let name = format!("_unigo.{domain}.");
    let expected = format!("unigo-verify={token}");
    match resolver.lookup(name, RecordType::TXT).await {
        Ok(lookup) => {
            for record in lookup.answers() {
                if let RData::TXT(txt) = &record.data {
                    let mut joined = Vec::new();
                    for part in txt.txt_data.iter() {
                        joined.extend_from_slice(part);
                    }
                    let value = String::from_utf8_lossy(&joined);
                    if value.trim() == expected {
                        return VerifyOutcome::Verified;
                    }
                }
            }
            VerifyOutcome::NotFound
        }
        Err(e) => {
            let msg = e.to_string();
            if msg.to_ascii_lowercase().contains("no record")
                || msg.to_ascii_lowercase().contains("nxdomain")
            {
                VerifyOutcome::NotFound
            } else {
                VerifyOutcome::Error(msg)
            }
        }
    }
}
