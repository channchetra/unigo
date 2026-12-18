//! Lightweight HTML metadata fetcher used to pre-fill the link builder's
//! title, description and social image fields. No external service.
use serde::Serialize;
use std::collections::HashMap;
use std::time::Duration;

use crate::util::resolve_url;

#[derive(Debug, Clone, Default, Serialize)]
pub struct MetaTags {
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
}

pub async fn fetch_metatags(client: &reqwest::Client, url: &str) -> Result<MetaTags, String> {
    let resp = client
        .get(url)
        .timeout(Duration::from_secs(6))
        .header("user-agent", "Mozilla/5.0 (compatible; UniGoBot/1.0; +metatags)")
        .header("accept", "text/html,application/xhtml+xml")
        .send()
        .await
        .map_err(|e| format!("Couldn't fetch the page: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("The page returned HTTP {}", resp.status().as_u16()));
    }
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !content_type.is_empty() && !content_type.contains("html") && !content_type.contains("xml") {
        return Err("That URL isn't an HTML page.".into());
    }
    let final_url = resp.url().to_string();
    let mut body = Vec::new();
    let mut resp = resp;
    while body.len() < 256 * 1024 {
        match resp.chunk().await {
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(_) => break,
        }
    }
    let html = String::from_utf8_lossy(&body);
    Ok(extract_meta(&html, &final_url))
}

pub fn extract_meta(html: &str, base_url: &str) -> MetaTags {
    let lower = html.to_ascii_lowercase();
    let mut meta = MetaTags::default();

    // <title>
    if let Some(start) = lower.find("<title") {
        if let Some(gt) = lower[start..].find('>') {
            let content_start = start + gt + 1;
            if let Some(end_rel) = lower[content_start..].find("</title") {
                let raw = html[content_start..content_start + end_rel].trim();
                let text = collapse_ws(&decode_entities(raw));
                if !text.is_empty() {
                    meta.title = Some(truncate(&text, 200));
                }
            }
        }
    }

    let mut og_title: Option<String> = None;
    let mut og_desc: Option<String> = None;
    let mut meta_desc: Option<String> = None;
    let mut tw_title: Option<String> = None;
    let mut tw_desc: Option<String> = None;
    let mut og_image: Option<String> = None;
    let mut tw_image: Option<String> = None;

    // <meta ...> tags
    let mut idx = 0;
    while let Some(pos) = lower[idx..].find("<meta") {
        let start = idx + pos;
        let Some(end_offset) = find_tag_end(html, start) else {
            break;
        };
        let tag = &html[start..end_offset];
        let attrs = parse_attrs(tag);
        let key = attrs
            .get("property")
            .or_else(|| attrs.get("name"))
            .or_else(|| attrs.get("itemprop"))
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if let Some(content) = attrs.get("content") {
            let content = collapse_ws(&decode_entities(content));
            if content.is_empty() {
                continue;
            }
            match key.as_str() {
                "og:title" => og_title = Some(content),
                "og:description" => og_desc = Some(content),
                "description" => meta_desc = Some(content),
                "twitter:title" => tw_title = Some(content),
                "twitter:description" => tw_desc = Some(content),
                "og:image" | "og:image:url" | "og:image:secure_url" => {
                    if og_image.is_none() {
                        og_image = Some(content)
                    }
                }
                "twitter:image" | "twitter:image:src" => {
                    if tw_image.is_none() {
                        tw_image = Some(content)
                    }
                }
                _ => {}
            }
        }
        idx = end_offset;
    }

    if meta.title.is_none() {
        meta.title = og_title.or(tw_title).map(|t| truncate(&t, 200));
    }
    meta.description = og_desc
        .or(meta_desc)
        .or(tw_desc)
        .map(|d| truncate(&d, 500));
    meta.image = og_image
        .or(tw_image)
        .and_then(|src| resolve_url(base_url, &src));
    meta
}

fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    return Some(i + 1);
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_attrs(tag: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let bytes = tag.as_bytes();
    let mut i = 0;
    // Skip "<meta" or "<link"
    while i < bytes.len() && bytes[i] != b' ' && bytes[i] != b'\t' && bytes[i] != b'\n' && bytes[i] != b'\r' {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/' || bytes[i] == b'>') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name = tag[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let value;
            if bytes[i] == b'"' || bytes[i] == b'\'' {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                value = tag[v_start..i.min(tag.len())].to_string();
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                value = tag[v_start..i].to_string();
            }
            if !name.is_empty() {
                out.insert(name, value);
            }
        } else if !name.is_empty() {
            out.insert(name, String::new());
        } else {
            i += 1;
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    let mut out = s
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ");
    // Numeric entities
    while let Some(pos) = out.find("&#") {
        let rest = &out[pos + 2..];
        let Some(semi) = rest.find(';') else { break };
        if semi == 0 || semi > 10 {
            break;
        }
        let entity = &rest[..semi];
        let parsed = if let Some(hex) = entity.strip_prefix('x').or_else(|| entity.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()
        } else {
            entity.parse::<u32>().ok()
        };
        match parsed.and_then(char::from_u32) {
            Some(ch) => {
                let end = pos + 2 + semi + 1;
                out.replace_range(pos..end, &ch.to_string());
            }
            None => break,
        }
    }
    out
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_meta_tags() {
        let html = r#"<html><head><title>Hello &amp; World</title>
            <meta content="A great page" name="description">
            <meta property="og:title" content="OG Title">
            <meta property="og:image" content="/img/og.png">
            </head></html>"#;
        let meta = extract_meta(html, "https://example.com/page");
        assert_eq!(meta.title.as_deref(), Some("Hello & World"));
        assert_eq!(meta.description.as_deref(), Some("A great page"));
        assert_eq!(meta.image.as_deref(), Some("https://example.com/img/og.png"));
    }
}
