//! Bulk link import: CSV text/files, Excel workbooks and Google Sheets.
//!
//! All sources normalize into [`ParsedRow`] records with the same columns:
//! `url` (required), `key`, `domain`, `title`, `description`, `tags`
//! (comma or semicolon separated) and `folder` (existing folder name).
use std::io::Cursor;
use std::time::Duration;

use calamine::{Data, Reader};
use serde::Serialize;

/// Maximum rows accepted in one import request.
pub const MAX_IMPORT_ROWS: usize = 5000;
/// Maximum uploaded file / fetched sheet size (8 MB).
pub const MAX_IMPORT_BYTES: usize = 8 * 1024 * 1024;
/// Maximum uncompressed size of a zipped workbook (xlsx/xlsb/ods) — guards
/// against zip bombs that expand far beyond the 8 MB upload limit.
pub const MAX_WORKBOOK_UNCOMPRESSED: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportRow {
    pub url: String,
    pub key: Option<String>,
    pub domain: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub folder: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParsedRow {
    /// 1-based row number in the source (the header is row 1).
    pub line: usize,
    #[serde(flatten)]
    pub row: ImportRow,
}

fn norm_header(h: &str) -> String {
    h.trim()
        .trim_start_matches('\u{feff}')
        .to_ascii_lowercase()
        .replace([' ', '-'], "_")
}

fn field_index(headers: &[String], aliases: &[&str]) -> Option<usize> {
    aliases
        .iter()
        .find_map(|alias| headers.iter().position(|h| h == alias))
}

struct ColumnMap {
    url: usize,
    key: Option<usize>,
    domain: Option<usize>,
    title: Option<usize>,
    description: Option<usize>,
    tags: Option<usize>,
    folder: Option<usize>,
}

impl ColumnMap {
    fn from_headers(headers: &[String]) -> Option<Self> {
        let url = field_index(headers, &["url", "destination", "destination_url", "link"])?;
        Some(ColumnMap {
            url,
            key: field_index(headers, &["key", "slug", "short", "short_key", "alias"]),
            domain: field_index(headers, &["domain"]),
            title: field_index(headers, &["title", "name"]),
            description: field_index(headers, &["description", "desc"]),
            tags: field_index(headers, &["tags", "tag"]),
            folder: field_index(headers, &["folder"]),
        })
    }

    fn row_from<F>(&self, line: usize, get: F) -> ParsedRow
    where
        F: Fn(usize) -> String,
    {
        let clean = |v: String| {
            let v = v.trim().to_string();
            if v.is_empty() { None } else { Some(v) }
        };
        let tags = self
            .tags
            .map(|i| {
                get(i)
                    .split([';', ','])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        ParsedRow {
            line,
            row: ImportRow {
                url: get(self.url).trim().to_string(),
                key: self.key.and_then(|i| clean(get(i))),
                domain: self.domain.and_then(|i| clean(get(i))),
                title: self.title.and_then(|i| clean(get(i))),
                description: self.description.and_then(|i| clean(get(i))),
                tags,
                folder: self.folder.and_then(|i| clean(get(i))),
            },
        }
    }
}

/// Parse CSV text with a header row (must contain a `url` column).
pub fn parse_csv(text: &str) -> Result<Vec<ParsedRow>, String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut rdr = csv::ReaderBuilder::new()
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let headers_row = rdr
        .headers()
        .map_err(|e| format!("Could not read the CSV header row: {e}"))?
        .clone();
    let headers: Vec<String> = headers_row.iter().map(norm_header).collect();
    let Some(cols) = ColumnMap::from_headers(&headers) else {
        return Err(
            "The first row must be a CSV header that includes a \"url\" column.".into(),
        );
    };
    let mut out = Vec::new();
    for (i, record) in rdr.records().enumerate() {
        let Ok(rec) = record else {
            continue;
        };
        if rec.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        out.push(cols.row_from(i + 2, |idx| rec.get(idx).unwrap_or("").to_string()));
        if out.len() > MAX_IMPORT_ROWS {
            return Err(format!(
                "Import is limited to {MAX_IMPORT_ROWS} rows per batch. Split the data and try again."
            ));
        }
    }
    if out.is_empty() {
        return Err("No data rows found below the header.".into());
    }
    Ok(out)
}

fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Float(f) => {
            if f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{f:.0}")
            } else {
                f.to_string()
            }
        }
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
        Data::DateTime(dt) => dt.to_string(),
        Data::Error(e) => format!("#ERROR:{e:?}"),
    }
}

/// Parse an Excel workbook (.xlsx, .xls, .xlsb, .ods) from raw bytes.
/// Reads the first worksheet; the first non-empty row is the header row.
pub fn parse_excel(bytes: &[u8]) -> Result<Vec<ParsedRow>, String> {
    if bytes.is_empty() {
        return Err("The uploaded file is empty.".into());
    }
    // Guard against zip bombs before handing the workbook to the parser.
    if bytes.starts_with(b"PK\x03\x04") {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes.to_vec()))
            .map_err(|_| "Could not read the spreadsheet archive (not a valid workbook).".to_string())?;
        if archive.len() > 512 {
            return Err("The workbook has too many internal parts; split it into smaller files.".into());
        }
        let mut total: u64 = 0;
        for i in 0..archive.len() {
            let entry = archive
                .by_index_raw(i)
                .map_err(|_| "Could not inspect the spreadsheet archive.".to_string())?;
            total = total.saturating_add(entry.size());
            if total > MAX_WORKBOOK_UNCOMPRESSED {
                return Err(format!(
                    "The workbook expands to more than {} MB when decompressed; split it into smaller files.",
                    MAX_WORKBOOK_UNCOMPRESSED / (1024 * 1024)
                ));
            }
        }
    }
    let cursor = Cursor::new(bytes.to_vec());
    let mut workbook = calamine::open_workbook_auto_from_rs(cursor)
        .map_err(|e| format!("Could not read the spreadsheet: {e}"))?;
    let range = workbook
        .worksheet_range_at(0)
        .ok_or_else(|| "The workbook doesn't contain any worksheets.".to_string())?
        .map_err(|e| format!("Could not read the first worksheet: {e}"))?;
    let mut rows_iter = range.rows();
    let mut header_row: Option<(usize, Vec<String>)> = None;
    for (i, r) in rows_iter.by_ref().enumerate() {
        let cells: Vec<String> = r.iter().map(cell_to_string).collect();
        if cells.iter().any(|c| !c.trim().is_empty()) {
            header_row = Some((i + 1, cells));
            break;
        }
    }
    let Some((header_line, header_cells)) = header_row else {
        return Err("The first worksheet is empty.".into());
    };
    let headers: Vec<String> = header_cells.iter().map(|h| norm_header(h)).collect();
    let Some(cols) = ColumnMap::from_headers(&headers) else {
        return Err(
            "The first row of the sheet must include a \"url\" column header.".into(),
        );
    };
    let mut out = Vec::new();
    for (i, r) in rows_iter.enumerate() {
        let line = header_line + i + 1;
        let cells: Vec<String> = r.iter().map(cell_to_string).collect();
        if cells.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        out.push(cols.row_from(line, |idx| cells.get(idx).cloned().unwrap_or_default()));
        if out.len() > MAX_IMPORT_ROWS {
            return Err(format!(
                "Import is limited to {MAX_IMPORT_ROWS} rows per batch. Split the file and try again."
            ));
        }
    }
    if out.is_empty() {
        return Err("No data rows found below the header row.".into());
    }
    Ok(out)
}

/// Validate a user-supplied Google Sheets link and convert it to its CSV export
/// URL on `docs.google.com`. Only Google Sheets URLs are accepted, which keeps
/// the fetch path constrained (no arbitrary server-side URL fetching).
pub fn google_sheet_csv_url(input: &str) -> Result<String, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("Paste a Google Sheets link first.".into());
    }
    let raw_path = raw.split(['?', '#']).next().unwrap_or("");
    if raw_path
        .split('/')
        .any(|seg| seg == ".." || seg.eq_ignore_ascii_case("%2e%2e") || seg.eq_ignore_ascii_case(".%2e") || seg.eq_ignore_ascii_case("%2e."))
    {
        return Err(invalid_sheet_link());
    }
    let parsed = url::Url::parse(raw)
        .map_err(|_| "That doesn't look like a Google Sheets link.".to_string())?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err("Paste an https://docs.google.com/spreadsheets/… link.".into());
    }
    if parsed.host_str() != Some("docs.google.com") {
        return Err(
            "Only Google Sheets links on docs.google.com are supported. Share the sheet or paste its link."
                .into(),
        );
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    let valid_id = |s: &str| {
        !s.is_empty()
            && s.len() <= 200
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };

    // Published-to-web sheets: /spreadsheets/d/e/<pubid>/pubhtml or /pub...
    if segments.first() == Some(&"spreadsheets")
        && segments.get(1) == Some(&"d")
        && segments.get(2) == Some(&"e")
    {
        let pubid = segments.get(3).copied().unwrap_or("");
        if !valid_id(pubid) {
            return Err("That Google Sheets link is missing its sheet ID.".into());
        }
        return Ok(format!(
            "https://docs.google.com/spreadsheets/d/e/{pubid}/pub?output=csv"
        ));
    }

    // Regular sheet links (optionally with /u/<n>/): /spreadsheets/(u/<n>/)?d/<id>/...
    let rest: &[&str] = if segments.first() == Some(&"spreadsheets")
        && segments.get(1) == Some(&"u")
    {
        if segments.get(3) != Some(&"d") {
            return Err(invalid_sheet_link());
        }
        &segments[3..]
    } else if segments.first() == Some(&"spreadsheets") {
        &segments[1..]
    } else {
        return Err(invalid_sheet_link());
    };
    if rest.first() != Some(&"d") {
        return Err(invalid_sheet_link());
    }
    let sheet_id = rest.get(1).copied().unwrap_or("");
    if !valid_id(sheet_id) {
        return Err(invalid_sheet_link());
    }
    // The worksheet tab id can be a query param (?gid=0) or a fragment (#gid=0).
    let mut gid: Option<String> = None;
    for (k, v) in parsed.query_pairs() {
        if k == "gid" && !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()) {
            gid = Some(v.to_string());
        }
    }
    if gid.is_none() {
        if let Some(frag) = parsed.fragment() {
            for pair in frag.split('&') {
                if let Some(v) = pair.strip_prefix("gid=") {
                    if !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()) {
                        gid = Some(v.to_string());
                    }
                }
            }
        }
    }
    let mut url = format!("https://docs.google.com/spreadsheets/d/{sheet_id}/export?format=csv");
    if let Some(g) = gid {
        url.push_str("&gid=");
        url.push_str(&g);
    }
    Ok(url)
}

fn invalid_sheet_link() -> String {
    "Paste a Google Sheets link like https://docs.google.com/spreadsheets/d/…/edit.".into()
}

/// Fetch a Google Sheet as CSV text.
///
/// `base` defaults to `https://docs.google.com`; deployments behind a proxy
/// (and tests) can override it with `UNIGO_GOOGLE_SHEETS_BASE`, in which case
/// only the validated Google path + query is sent to that base.
pub async fn fetch_google_sheet_csv(
    client: &reqwest::Client,
    base: &str,
    input: &str,
) -> Result<String, String> {
    let canonical = google_sheet_csv_url(input)?;
    let base = base.trim_end_matches('/');
    let fetch_url = if base == "https://docs.google.com" {
        canonical.clone()
    } else {
        let parsed = url::Url::parse(&canonical).map_err(|_| invalid_sheet_link())?;
        let mut path = parsed.path().to_string();
        if let Some(q) = parsed.query() {
            path.push('?');
            path.push_str(q);
        }
        format!("{base}{path}")
    };
    let mut resp = client
        .get(&fetch_url)
        .timeout(Duration::from_secs(20))
        .header(reqwest::header::ACCEPT, "text/csv,text/plain;q=0.9,*/*;q=0.5")
        .send()
        .await
        .map_err(|e| format!("Could not reach Google Sheets: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Google Sheets returned HTTP {}. Make sure the sheet is shared with \"Anyone with the link\" (Viewer), or publish it to the web.",
            resp.status().as_u16()
        ));
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Could not read the Google Sheet export: {e}"))?
    {
        if body.len() + chunk.len() > MAX_IMPORT_BYTES {
            return Err(format!(
                "The Google Sheet export is larger than {} MB. Import it in smaller batches.",
                MAX_IMPORT_BYTES / (1024 * 1024)
            ));
        }
        body.extend_from_slice(&chunk);
    }
    if body.is_empty() {
        return Err("The Google Sheet export was empty.".into());
    }
    let text = String::from_utf8(body)
        .map_err(|_| "The Google Sheet export wasn't valid UTF-8 CSV.".to_string())?;
    let trimmed = text.trim_start();
    if content_type.contains("text/html") || trimmed.starts_with("<!DOCTYPE") || trimmed.starts_with("<html") {
        return Err(
            "Google Sheets returned a web page instead of CSV. Share the sheet with \"Anyone with the link\" (Viewer), or use File → Share → Publish to web."
                .into(),
        );
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_parses_headers_aliases_and_tags() {
        let csv = "URL, Key ,Title,Tags,Folder,Domain\nhttps://example.com/a,abc,Title A,one;two,Campaigns,go.example.com\n,,, ,,\n";
        let rows = parse_csv(csv).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].line, 2);
        assert_eq!(rows[0].row.url, "https://example.com/a");
        assert_eq!(rows[0].row.key.as_deref(), Some("abc"));
        assert_eq!(rows[0].row.tags, vec!["one", "two"]);
        assert_eq!(rows[0].row.folder.as_deref(), Some("Campaigns"));
        assert_eq!(rows[0].row.domain.as_deref(), Some("go.example.com"));
    }

    #[test]
    fn csv_requires_url_column() {
        let err = parse_csv("key,title\nabc,Hello\n").unwrap_err();
        assert!(err.contains("\"url\" column"), "{err}");
        let err = parse_csv("url\n").unwrap_err();
        assert!(err.contains("No data rows"), "{err}");
    }

    #[test]
    fn google_sheet_urls_are_converted_and_validated() {
        assert_eq!(
            google_sheet_csv_url("https://docs.google.com/spreadsheets/d/ABC_123-xyz/edit#gid=42").unwrap(),
            "https://docs.google.com/spreadsheets/d/ABC_123-xyz/export?format=csv&gid=42"
        );
        assert_eq!(
            google_sheet_csv_url("https://docs.google.com/spreadsheets/u/0/d/ABC123/edit?gid=7&usp=sharing").unwrap(),
            "https://docs.google.com/spreadsheets/d/ABC123/export?format=csv&gid=7"
        );
        assert_eq!(
            google_sheet_csv_url("https://docs.google.com/spreadsheets/d/e/2PACX-abcDEF_123/pubhtml?gid=0&single=true").unwrap(),
            "https://docs.google.com/spreadsheets/d/e/2PACX-abcDEF_123/pub?output=csv"
        );
        // Reject other hosts, schemes and malformed paths (SSRF protection).
        assert!(google_sheet_csv_url("https://evil.example.com/spreadsheets/d/abc/edit").is_err());
        assert!(google_sheet_csv_url("http://169.254.169.254/latest/meta-data").is_err());
        assert!(google_sheet_csv_url("file:///etc/passwd").is_err());
        assert!(google_sheet_csv_url("https://docs.google.com/spreadsheets/d/abc/../evil").is_err());
        assert!(google_sheet_csv_url("").is_err());
    }
}
