//! Country-level IP geolocation powered by
//! [ipverse/geo-ip-blocks](https://github.com/ipverse/geo-ip-blocks).
//!
//! ipverse publishes aggregated IPv4/IPv6 prefixes per country (daily updates)
//! as plain-text files under `country/<cc>/<cc>-ipv4.txt` and
//! `<cc>-ipv6.txt`. We compile those files into a compact binary index
//! (`unigo geoip-build`) that is baked into the Docker image and loaded into
//! memory at startup as two sorted range tables (IPv4 + IPv6).
//!
//! Lookups are lock-free binary searches over `u32` / `u128` ranges — roughly
//! 20 comparisons, no allocations, no external service, no MaxMind license.
//!
//! Binary format (`UNIGEO01`):
//! ```text
//! magic[8] = "UNIGEO01"
//! v4_count: u32 LE
//! v6_count: u32 LE
//! v4[v4_count]: start u32 LE, end u32 LE, country[2]   (10 bytes each)
//! v6[v6_count]: start u128 LE, end u128 LE, country[2] (34 bytes each)
//! ```
use std::fmt;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"UNIGEO01";
const MAX_PREFIXES: usize = 8_000_000;

#[derive(Debug, Clone)]
pub struct GeoIpBlocks {
    v4: Vec<Block4>,
    v6: Vec<Block6>,
}

#[derive(Debug, Clone, Copy)]
struct Block4 {
    start: u32,
    end: u32,
    cc: [u8; 2],
}

#[derive(Debug, Clone, Copy)]
struct Block6 {
    start: u128,
    end: u128,
    cc: [u8; 2],
}

impl fmt::Display for GeoIpBlocks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} IPv4 + {} IPv6 country prefixes",
            self.v4.len(),
            self.v6.len()
        )
    }
}

#[derive(Debug, Clone)]
pub struct BuildStats {
    pub countries: usize,
    pub ipv4_prefixes: usize,
    pub ipv6_prefixes: usize,
    pub bytes: usize,
    pub overlaps_trimmed: usize,
}

impl GeoIpBlocks {
    /// Load a compiled ipverse binary index.
    pub fn load(path: &Path) -> Result<Self, String> {
        let data = fs::read(path)
            .map_err(|e| format!("could not read {}: {e}", path.display()))?;
        Self::from_bytes(&data)
            .map_err(|e| format!("invalid GeoIP index {}: {e}", path.display()))
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        if data.len() < 16 || &data[..8] != MAGIC {
            return Err("bad magic or truncated header".into());
        }
        let count4 = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
        let count6 = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
        if count4 > MAX_PREFIXES || count6 > MAX_PREFIXES {
            return Err("prefix count out of range".into());
        }
        let expected = 16usize
            .checked_add(count4.checked_mul(10).ok_or("size overflow")?)
            .and_then(|n| n.checked_add(count6.checked_mul(34).ok_or("size overflow").ok()?))
            .ok_or("size overflow")?;
        if data.len() != expected {
            return Err(format!(
                "size mismatch: expected {expected} bytes, got {}",
                data.len()
            ));
        }
        let mut v4 = Vec::with_capacity(count4);
        let mut off = 16usize;
        for _ in 0..count4 {
            let start = u32::from_le_bytes(data[off..off + 4].try_into().unwrap());
            let end = u32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap());
            let cc = [data[off + 8], data[off + 9]];
            v4.push(Block4 { start, end, cc });
            off += 10;
        }
        let mut v6 = Vec::with_capacity(count6);
        for _ in 0..count6 {
            let start = u128::from_le_bytes(data[off..off + 16].try_into().unwrap());
            let end = u128::from_le_bytes(data[off + 16..off + 32].try_into().unwrap());
            let cc = [data[off + 32], data[off + 33]];
            v6.push(Block6 { start, end, cc });
            off += 34;
        }
        // Validate ordering so binary search is always sound.
        if v4.windows(2).any(|w| w[1].start <= w[0].end) {
            return Err("IPv4 table is not strictly ordered".into());
        }
        if v6.windows(2).any(|w| w[1].start <= w[0].end) {
            return Err("IPv6 table is not strictly ordered".into());
        }
        Ok(GeoIpBlocks { v4, v6 })
    }

    /// Look up an IP address. Returns the ISO-3166 alpha-2 country code.
    pub fn lookup(&self, ip: IpAddr) -> Option<[u8; 2]> {
        match ip {
            IpAddr::V4(v4) => {
                let n = u32::from(v4);
                let idx = self.v4.partition_point(|b| b.start <= n);
                if idx == 0 {
                    return None;
                }
                let b = &self.v4[idx - 1];
                (n <= b.end).then_some(b.cc)
            }
            IpAddr::V6(v6) => {
                // IPv4-mapped IPv6 addresses (::ffff:a.b.c.d) use the IPv4 table.
                if let Some(mapped) = v6.to_ipv4_mapped() {
                    return self.lookup(IpAddr::V4(mapped));
                }
                let n = u128::from(v6);
                let idx = self.v6.partition_point(|b| b.start <= n);
                if idx == 0 {
                    return None;
                }
                let b = &self.v6[idx - 1];
                (n <= b.end).then_some(b.cc)
            }
        }
    }

    /// Look up an IP address and return the uppercase country code string.
    pub fn country_code(&self, ip: IpAddr) -> Option<String> {
        self.lookup(ip).map(|cc| {
            let s = [cc[0].to_ascii_uppercase(), cc[1].to_ascii_uppercase()];
            String::from_utf8_lossy(&s).to_string()
        })
    }

}

fn parse_ipv4_cidr(line: &str) -> Result<(u32, u32), String> {
    let (addr, prefix) = line
        .split_once('/')
        .ok_or_else(|| format!("expected CIDR, got \"{line}\""))?;
    let ip: Ipv4Addr = addr
        .trim()
        .parse()
        .map_err(|_| format!("invalid IPv4 address in \"{line}\""))?;
    let prefix: u32 = prefix
        .trim()
        .parse()
        .map_err(|_| format!("invalid IPv4 prefix length in \"{line}\""))?;
    if prefix > 32 {
        return Err(format!("IPv4 prefix length > 32 in \"{line}\""));
    }
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    let start = u32::from(ip) & mask;
    let end = start | !mask;
    Ok((start, end))
}

fn parse_ipv6_cidr(line: &str) -> Result<(u128, u128), String> {
    let (addr, prefix) = line
        .split_once('/')
        .ok_or_else(|| format!("expected CIDR, got \"{line}\""))?;
    let ip: Ipv6Addr = addr
        .trim()
        .parse()
        .map_err(|_| format!("invalid IPv6 address in \"{line}\""))?;
    let prefix: u32 = prefix
        .trim()
        .parse()
        .map_err(|_| format!("invalid IPv6 prefix length in \"{line}\""))?;
    if prefix > 128 {
        return Err(format!("IPv6 prefix length > 128 in \"{line}\""));
    }
    let mask = if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    };
    let start = u128::from(ip) & mask;
    let end = start | !mask;
    Ok((start, end))
}

fn read_prefixes(path: &Path) -> Result<Vec<String>, String> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("could not read {}: {e}", path.display()))?;
    Ok(content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect())
}

/// Compile ipverse `country/` directory into a compact binary index file.
pub fn build_from_ipverse_dir(country_dir: &Path, out_file: &Path) -> Result<BuildStats, String> {
    let entries = fs::read_dir(country_dir)
        .map_err(|e| format!("could not read country directory {}: {e}", country_dir.display()))?;
    let mut v4: Vec<Block4> = Vec::new();
    let mut v6: Vec<Block6> = Vec::new();
    let mut countries = 0usize;

    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("could not read directory entry: {e}"))?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.len() == 2 && name.bytes().all(|b| b.is_ascii_lowercase()) {
            dirs.push(path);
        }
    }
    dirs.sort();

    for dir in dirs {
        let cc_lower = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let bytes = cc_lower.as_bytes();
        if bytes.len() != 2 || !bytes.iter().all(|b| b.is_ascii_lowercase()) {
            continue;
        }
        let cc = [bytes[0], bytes[1]];
        let v4_file = dir.join(format!("{cc_lower}-ipv4.txt"));
        let v6_file = dir.join(format!("{cc_lower}-ipv6.txt"));
        let mut found_any = false;
        if v4_file.exists() {
            found_any = true;
            for line in read_prefixes(&v4_file)? {
                let (start, end) = parse_ipv4_cidr(&line)
                    .map_err(|e| format!("{}: {e}", v4_file.display()))?;
                v4.push(Block4 { start, end, cc });
            }
        }
        if v6_file.exists() {
            found_any = true;
            for line in read_prefixes(&v6_file)? {
                let (start, end) = parse_ipv6_cidr(&line)
                    .map_err(|e| format!("{}: {e}", v6_file.display()))?;
                v6.push(Block6 { start, end, cc });
            }
        }
        if found_any {
            countries += 1;
        }
        if v4.len() > MAX_PREFIXES || v6.len() > MAX_PREFIXES {
            return Err("too many prefixes in dataset".into());
        }
    }
    if v4.is_empty() && v6.is_empty() {
        return Err(format!(
            "no ipverse prefix files (*-ipv4.txt / *-ipv6.txt) found under {}",
            country_dir.display()
        ));
    }

    finish_build(v4, v6, countries, out_file)
}

fn finish_build(
    mut v4: Vec<Block4>,
    mut v6: Vec<Block6>,
    countries: usize,
    out_file: &Path,
) -> Result<BuildStats, String> {
    if v4.is_empty() && v6.is_empty() {
        return Err("no ipverse prefixes found in GeoIP dataset".into());
    }
    if v4.len() > MAX_PREFIXES || v6.len() > MAX_PREFIXES {
        return Err("too many prefixes in dataset".into());
    }
    let mut overlaps_trimmed = 0usize;
    v4.sort_unstable_by_key(|b| (b.start, b.end));
    let mut clean4: Vec<Block4> = Vec::with_capacity(v4.len());
    for mut b in v4 {
        if let Some(prev) = clean4.last_mut() {
            if b.start <= prev.end {
                overlaps_trimmed += 1;
                if b.end <= prev.end {
                    continue;
                }
                b.start = prev.end + 1;
            }
        }
        clean4.push(b);
    }

    v6.sort_unstable_by_key(|b| (b.start, b.end));
    let mut clean6: Vec<Block6> = Vec::with_capacity(v6.len());
    for mut b in v6 {
        if let Some(prev) = clean6.last_mut() {
            if b.start <= prev.end {
                overlaps_trimmed += 1;
                if b.end <= prev.end {
                    continue;
                }
                b.start = prev.end + 1;
            }
        }
        clean6.push(b);
    }

    let total = 16 + clean4.len() * 10 + clean6.len() * 34;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(clean4.len() as u32).to_le_bytes());
    out.extend_from_slice(&(clean6.len() as u32).to_le_bytes());
    for b in &clean4 {
        out.extend_from_slice(&b.start.to_le_bytes());
        out.extend_from_slice(&b.end.to_le_bytes());
        out.extend_from_slice(&b.cc);
    }
    for b in &clean6 {
        out.extend_from_slice(&b.start.to_le_bytes());
        out.extend_from_slice(&b.end.to_le_bytes());
        out.extend_from_slice(&b.cc);
    }

    if let Some(parent) = out_file.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    let tmp = out_file.with_extension(format!("tmp-{}", crate::util::random_token(4)));
    fs::write(&tmp, &out).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, out_file)
        .map_err(|e| format!("could not move index to {}: {e}", out_file.display()))?;

    Ok(BuildStats {
        countries,
        ipv4_prefixes: clean4.len(),
        ipv6_prefixes: clean6.len(),
        bytes: out.len(),
        overlaps_trimmed,
    })
}

/// Download ipverse `geo-ip-blocks` archive and compile it into [out_file].
pub async fn fetch_and_build_ipverse(
    client: &reqwest::Client,
    source_url: &str,
    out_file: &Path,
) -> Result<BuildStats, String> {
    let resp = client
        .get(source_url)
        .timeout(std::time::Duration::from_secs(120))
        .header("User-Agent", "UniGo/1.0 geoip-updater")
        .send()
        .await
        .map_err(|e| format!("GeoIP download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GeoIP source returned HTTP {}", resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("GeoIP download failed: {e}"))?;
    if bytes.len() > 256 * 1024 * 1024 {
        return Err("GeoIP archive is unexpectedly large".into());
    }
    build_from_ipverse_zip(&bytes, out_file)
}

/// Compile an ipverse GitHub zip archive in memory into the compact index.
pub fn build_from_ipverse_zip(bytes: &[u8], out_file: &Path) -> Result<BuildStats, String> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("invalid GeoIP zip archive: {e}"))?;
    let mut v4: Vec<Block4> = Vec::new();
    let mut v6: Vec<Block6> = Vec::new();
    let mut countries = std::collections::HashSet::new();

    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| format!("could not read GeoIP archive member: {e}"))?;
        if file.is_dir() {
            continue;
        }
        let member_name = file
            .name()
            .map(|n| n.to_string())
            .unwrap_or_default();
        let name_lower = member_name.replace('\\', "/").to_ascii_lowercase();
        if !name_lower.contains("/country/") {
            continue;
        }
        let is_v4 = name_lower.ends_with("-ipv4.txt");
        let is_v6 = name_lower.ends_with("-ipv6.txt");
        if !is_v4 && !is_v6 {
            continue;
        }
        let parts: Vec<&str> = name_lower.split('/').collect();
        if parts.len() < 2 {
            continue;
        }
        let file_name = parts[parts.len() - 1];
        if file_name.len() < 2 {
            continue;
        }
        let cc_bytes = &file_name.as_bytes()[..2];
        if !cc_bytes.iter().all(|b| b.is_ascii_lowercase()) {
            continue;
        }
        let cc = [cc_bytes[0], cc_bytes[1]];
        let parent_cc = parts[parts.len() - 2];
        if parent_cc.len() != 2 || parent_cc.as_bytes() != cc_bytes {
            continue;
        }
        let mut content = String::new();
        use std::io::Read;
        file.read_to_string(&mut content)
            .map_err(|e| format!("could not read {member_name} from GeoIP archive: {e}"))?;
        let file_name = parts[parts.len() - 1];
        let mut found = false;
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if is_v4 {
                let (start, end) = parse_ipv4_cidr(line)
                    .map_err(|e| format!("GeoIP archive {file_name}: {e}"))?;
                v4.push(Block4 { start, end, cc });
            } else {
                let (start, end) = parse_ipv6_cidr(line)
                    .map_err(|e| format!("GeoIP archive {file_name}: {e}"))?;
                v6.push(Block6 { start, end, cc });
            }
            found = true;
        }
        if found {
            countries.insert(cc);
        }
        if v4.len() > MAX_PREFIXES || v6.len() > MAX_PREFIXES {
            return Err("too many prefixes in dataset".into());
        }
    }
    finish_build(v4, v6, countries.len(), out_file)
}

/// Path where runtime GeoIP updates are stored (inside the persistent data dir).
pub fn runtime_dataset_path(data_dir: &Path) -> PathBuf {
    data_dir.join("geoip").join("ipverse.bin")
}

/// Resolve the GeoIP dataset path. Order:
/// 1. `<data_dir>/geoip/ipverse.bin` (persisted runtime updates);
/// 2. explicit `UNIGO_GEOIP_FILE` (configured);
/// 3. `/usr/share/unigo/geoip/ipverse.bin` (Docker image location).
pub fn resolve_dataset_path(explicit: Option<&Path>, data_dir: &Path) -> Option<(PathBuf, bool)> {
    let data_path = runtime_dataset_path(data_dir);
    if data_path.exists() {
        return Some((data_path, false));
    }
    if let Some(p) = explicit {
        return Some((p.to_path_buf(), true));
    }
    let image_path = PathBuf::from("/usr/share/unigo/geoip/ipverse.bin");
    if image_path.exists() {
        return Some((image_path, false));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "unigo-geoip-test-{}-{}-{}",
            tag,
            std::process::id(),
            crate::util::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("zz")).unwrap();
        fs::write(
            dir.join("zz").join("zz-ipv4.txt"),
            "# sample\n1.2.3.0/24\n5.6.0.0/16\n",
        )
        .unwrap();
        fs::write(
            dir.join("zz").join("zz-ipv6.txt"),
            "# sample\n2001:db8::/32\n",
        )
        .unwrap();
        // Second country with an adjacent IPv4 block.
        fs::create_dir_all(dir.join("yy")).unwrap();
        fs::write(dir.join("yy").join("yy-ipv4.txt"), "1.2.4.0/24\n").unwrap();
        dir
    }

    #[test]
    fn builds_loads_and_looks_up_ranges() {
        let dir = sample_dir("basic");
        let out = dir.join("out").join("ipverse.bin");
        let stats = build_from_ipverse_dir(&dir, &out).unwrap();
        assert_eq!(stats.countries, 2);
        assert_eq!(stats.ipv4_prefixes, 3);
        assert_eq!(stats.ipv6_prefixes, 1);
        assert_eq!(stats.bytes, 16 + 3 * 10 + 34);

        let geo = GeoIpBlocks::load(&out).unwrap();
        let cc = |ip: &str| geo.country_code(ip.parse().unwrap());
        assert_eq!(cc("1.2.3.1").as_deref(), Some("ZZ"));
        assert_eq!(cc("1.2.3.255").as_deref(), Some("ZZ"));
        assert_eq!(cc("1.2.4.0").as_deref(), Some("YY"));
        assert_eq!(cc("5.6.255.255").as_deref(), Some("ZZ"));
        assert_eq!(cc("5.7.0.0"), None);
        assert_eq!(cc("9.9.9.9"), None);
        assert_eq!(cc("2001:db8::1").as_deref(), Some("ZZ"));
        assert_eq!(cc("2001:db9::1"), None);
        // IPv4-mapped IPv6 addresses fall back to the IPv4 table.
        assert_eq!(cc("::ffff:1.2.3.5").as_deref(), Some("ZZ"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlapping_prefixes_are_trimmed_and_roundtrip() {
        let dir = sample_dir("overlap");
        fs::write(
            dir.join("zz").join("zz-ipv4.txt"),
            "1.2.3.0/24\n1.2.3.128/25\n",
        )
        .unwrap();
        let out = dir.join("ipverse.bin");
        let stats = build_from_ipverse_dir(&dir, &out).unwrap();
        assert!(stats.overlaps_trimmed >= 1);
        let geo = GeoIpBlocks::load(&out).unwrap();
        assert_eq!(geo.country_code("1.2.3.200".parse().unwrap()).as_deref(), Some("ZZ"));
        // Malformed data error
        assert!(GeoIpBlocks::from_bytes(b"bad").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
