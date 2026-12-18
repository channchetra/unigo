//! Template environment (MiniJinja) and embedded static assets (rust-embed).
use minijinja::{AutoEscape, Environment, Error as MjError, Value};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "templates/"]
struct Templates;

#[derive(RustEmbed)]
#[folder = "static/"]
pub struct Assets;

pub fn validate(env: &Environment<'static>) -> Result<(), String> {
    for name in Templates::iter() {
        env.get_template(&name).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

pub fn build_env() -> Environment<'static> {
    let mut env = Environment::new();
    env.set_loader(|name: &str| -> Result<Option<String>, MjError> {
        match Templates::get(name) {
            Some(file) => Ok(Some(String::from_utf8_lossy(&file.data).into_owned())),
            None => Ok(None),
        }
    });
    env.set_auto_escape_callback(|name| {
        if name.ends_with(".html") || name.ends_with(".xml") || name.ends_with(".svg") {
            AutoEscape::Html
        } else {
            AutoEscape::None
        }
    });

    env.add_filter("fdate", |ms: i64| crate::util::fmt_date(ms));
    env.add_filter("fdatetime", |ms: i64| crate::util::fmt_datetime(ms));
    env.add_filter("timeago", |ms: i64| crate::util::fmt_timeago(ms));
    env.add_filter("num", |n: i64| crate::util::fmt_num(n));
    env.add_filter("compact", |n: i64| crate::util::fmt_compact(n));
    env.add_filter("dateinput", |ms: i64| crate::util::datetime_local_input(ms));
    env.add_filter("dayinput", |ms: i64| crate::util::date_input(ms));
    env.add_filter("country", |code: &str| {
        if code.eq_ignore_ascii_case("unknown") || code.is_empty() {
            "Unknown".to_string()
        } else {
            crate::countries::country_name(code).to_string()
        }
    });
    env.add_filter("initials", |name: &str| crate::util::initials(name));
    env.add_filter("prettyurl", |url: &str| pretty_url(url));
    env.add_filter("truncate_mid", |s: &str, max: usize| truncate_mid(s, max));
    env.add_filter("jsonsafe", |v: Value| -> Value {
        let json = serde_json::to_string(&v).unwrap_or_else(|_| "null".into());
        let safe = json
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026");
        Value::from_safe_string(safe)
    });
    env.add_filter("planname", |id: &str| crate::plans::plan_name(id).to_string());
    env.add_filter("plural", |n: i64, word: &str| {
        if n == 1 {
            word.to_string()
        } else {
            format!("{word}s")
        }
    });
    env
}

/// Turn a URL into a compact readable label ("example.com/path").
pub fn pretty_url(url: &str) -> String {
    let s = url.trim();
    if s == "(direct)" {
        return s.to_string();
    }
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let s = s.strip_prefix("www.").unwrap_or(s);
    let s = s.trim_end_matches('/');
    truncate_mid(s, 64)
}

pub fn truncate_mid(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_string();
    }
    if max < 12 {
        return chars.into_iter().take(max).collect();
    }
    let head = (max - 1) * 2 / 3;
    let tail = max - 1 - head;
    let start: String = chars.iter().take(head).collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{start}…{end}")
}
